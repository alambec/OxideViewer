//! The media cells' own module (BF-13): the `media_cell` binary, a second
//! wasm module of the page, loaded the first time a study holds a waveform
//! or a video series (`media_host`). The waveform cell (ECG paper, stacked
//! channels, audio player: `waveforms`, `components::{waveform_viewport,
//! ecg_view, audio_player}`, `core::ecg`, the deserialisation of the
//! decoded document) and the video cell (`components::video_viewport`,
//! `video_codec`, `video_soft`, `video_load`, the deserialisation of the
//! index) are linked here, never in the app's module, which every session
//! loads; they run on the page's thread with a Leptos of their own, mounted
//! in an element the app gives.
//!
//! The app reaches the module through `window.oxideviewerMediaCell`,
//! installed by [`start`]:
//!
//! - `mountWaveform(element, props) → handle`: the waveform cell of `props`
//!   (`workspace`, `index`, `seriesUid`, `description`, `allowDownload`,
//!   `debug`, `lang`, `source`) mounted in `element`; `source` is how the
//!   module gets the series (it has no DICOMweb client):
//!   `source.instances()` → a promise of the instances newest first, each
//!   `[sop, contentDate, contentTime, instanceNumber | null]`,
//!   `source.document(sop)` → a promise of the decoding worker's reply
//!   (`decode_worker::decode_waveform_message`); a rejection is the
//!   message for the user;
//! - `mountVideo(element, props) → handle`: the video cell of `props`
//!   (`index`, `apart`, `description`, `allowDownload`, `debug`, `lang`,
//!   `videos`: the DICOM JSON of each video instance, `source`: a
//!   `video_load::VideoFetch`);
//! - `setVideos(handle, videos)`: the video instances of a video cell
//!   changed (its series' metadata came);
//! - `videoKey(handle, code) → bool`: a key of a video cell
//!   (`video::VideoKey::code`);
//! - `unmount(handle)`;
//! - `key(workspace, cell, key, shift) → bool`: whether a waveform cell took
//!   it;
//! - `setLang(code)`: the app's language changed;
//! - `reset(workspace)`: the workspace went, with its waveform series and
//!   views.
//!
//! Each workspace (`workspace`, a number the app draws) has its
//! `WaveformDocuments` under an `Owner` of the module: series and views
//! survive layout changes as in a single module. A video cell keeps
//! nothing once unmounted, as before.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use js_sys::{Array, Function, Object, Promise, Reflect};
use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlElement;

use oxideviewer_core::json::DicomJson;
use oxideviewer_core::study::InstanceMeta;

use crate::components::video_viewport::{VideoKeys, VideoViewport};
use crate::components::waveform_viewport::WaveformViewport;
use crate::decode_worker::{get, number};
use crate::i18n::{Lang, lang, set_lang};
use crate::sr_documents::SrInstance;
use crate::video::VideoKey;
use crate::video_load::VideoFetch;
use crate::waveforms::WaveformDocuments;

/// Property of `window` holding the module's functions.
pub const API_GLOBAL: &str = "oxideviewerMediaCell";

/// Where a waveform series comes from: functions of the app.
#[derive(Clone)]
pub struct WaveformSource {
    instances: Function,
    document: Function,
}

/// Text of a rejection or a thrown value.
fn reason(e: JsValue) -> String {
    e.as_string()
        .or_else(|| {
            e.dyn_ref::<js_sys::Error>()
                .map(|e| String::from(e.message()))
        })
        .unwrap_or_else(|| crate::i18n::tr("courbe indisponible").to_owned())
}

async fn call(f: &Function, arg: Option<&str>) -> Result<JsValue, String> {
    let promise = match arg {
        Some(a) => f.call1(&JsValue::NULL, &JsValue::from_str(a)),
        None => f.call0(&JsValue::NULL),
    }
    .map_err(reason)?;
    JsFuture::from(Promise::from(promise)).await.map_err(reason)
}

impl WaveformSource {
    fn from_js(source: &JsValue) -> Option<WaveformSource> {
        Some(WaveformSource {
            instances: get(source, "instances").dyn_into().ok()?,
            document: get(source, "document").dyn_into().ok()?,
        })
    }

    /// The instances of the series, newest first.
    pub async fn instances(&self) -> Result<Vec<SrInstance>, String> {
        let list: Array = call(&self.instances, None)
            .await?
            .dyn_into()
            .map_err(|_| "liste d'instances illisible".to_owned())?;
        Ok(list
            .iter()
            .filter_map(|item| instance_from_js(&item))
            .collect())
    }

    /// The decoding worker's reply for instance `sop`.
    pub async fn document(&self, sop: &str) -> Result<JsValue, String> {
        call(&self.document, Some(sop)).await
    }
}

/// An instance as the app sends it (`media_host::instance_to_js`).
fn instance_from_js(item: &JsValue) -> Option<SrInstance> {
    let item: &Array = item.dyn_ref()?;
    let text = |i| item.get(i).as_string().unwrap_or_default();
    Some(SrInstance {
        sop_uid: item.get(0).as_string()?,
        content_date: text(1),
        content_time: text(2),
        instance_number: item.get(3).as_f64().map(|n| n as i32),
    })
}

thread_local! {
    /// Series and views of each workspace, under an owner of the module.
    static WORKSPACES: RefCell<HashMap<u32, (Owner, WaveformDocuments)>> =
        RefCell::new(HashMap::new());
    /// Mounted cells by handle; dropping one unmounts it.
    static MOUNTED: RefCell<HashMap<u32, Box<dyn std::any::Any>>> = RefCell::new(HashMap::new());
    static NEXT_HANDLE: RefCell<u32> = const { RefCell::new(0) };
    /// Video cells by handle: their instances, their keys and their cell.
    static VIDEOS: RefCell<HashMap<u32, VideoCell>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy)]
struct VideoCell {
    instances: RwSignal<Vec<Arc<InstanceMeta>>>,
    keys: VideoKeys,
    index: usize,
}

fn next_handle() -> u32 {
    NEXT_HANDLE.with_borrow_mut(|n| {
        *n += 1;
        *n
    })
}

fn documents_of(workspace: u32) -> WaveformDocuments {
    if let Some(d) = WORKSPACES.with_borrow(|w| w.get(&workspace).map(|(_, d)| *d)) {
        return d;
    }
    let owner = Owner::new();
    let documents = owner.with(WaveformDocuments::new);
    WORKSPACES.with_borrow_mut(|w| w.insert(workspace, (owner, documents)));
    documents
}

fn apply_lang(code: &str) {
    if let Some(l) = Lang::parse(code)
        && l != lang()
    {
        set_lang(l);
    }
}

fn mount_waveform(el: HtmlElement, props: JsValue) -> u32 {
    let flag = |k| get(&props, k).as_bool().unwrap_or(false);
    let text = |k| get(&props, k).as_string().unwrap_or_default();
    let workspace = number(&props, "workspace").unwrap_or(0.0) as u32;
    let index = number(&props, "index").unwrap_or(0.0) as usize;
    let series_uid = text("seriesUid");
    let description = text("description");
    let (allow_download, debug) = (flag("allowDownload"), flag("debug"));
    apply_lang(&text("lang"));
    let Some(source) = WaveformSource::from_js(&get(&props, "source")) else {
        return 0;
    };
    let documents = documents_of(workspace);
    // Opened in the mounting, which starts the executor its loading needs.
    let handle = leptos::mount::mount_to(el, move || {
        let series = documents.open(&series_uid, source);
        view! {
            <WaveformViewport
                series=series
                series_description=description
                index=index
                documents=documents
                allow_download=allow_download
                debug=debug
            />
        }
    });
    let id = next_handle();
    MOUNTED.with_borrow_mut(|m| m.insert(id, Box::new(handle)));
    id
}

/// The video instances the app sends: the DICOM JSON of each.
fn videos_from_js(videos: &JsValue) -> Vec<Arc<InstanceMeta>> {
    let Some(list) = videos.dyn_ref::<Array>() else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|v| {
            let ds = DicomJson::parse(&v.as_string()?).ok()?;
            InstanceMeta::from_json(&ds).ok().map(Arc::new)
        })
        .collect()
}

fn mount_video(el: HtmlElement, props: JsValue) -> u32 {
    let flag = |k| get(&props, k).as_bool().unwrap_or(false);
    let index = number(&props, "index").unwrap_or(0.0) as usize;
    let apart = flag("apart");
    let description = get(&props, "description").as_string().unwrap_or_default();
    let (allow_download, debug) = (flag("allowDownload"), flag("debug"));
    apply_lang(&get(&props, "lang").as_string().unwrap_or_default());
    let Some(fetch) = VideoFetch::from_js(&get(&props, "source")) else {
        return 0;
    };
    let videos = videos_from_js(&get(&props, "videos"));
    let id = next_handle();
    let handle = leptos::mount::mount_to(el, move || {
        let cell = VideoCell {
            instances: RwSignal::new(videos),
            keys: VideoKeys::new(index + 1),
            index,
        };
        VIDEOS.with_borrow_mut(|v| v.insert(id, cell));
        view! {
            <VideoViewport
                instances=cell.instances
                fetch=fetch
                index=index
                apart=apart
                series_description=description
                allow_download=allow_download
                debug=debug
                keys=cell.keys
            />
        }
    });
    MOUNTED.with_borrow_mut(|m| m.insert(id, Box::new(handle)));
    id
}

fn set_videos(handle: u32, videos: JsValue) {
    if let Some(cell) = VIDEOS.with_borrow(|v| v.get(&handle).copied()) {
        cell.instances.try_set(videos_from_js(&videos));
    }
}

fn video_key(handle: u32, code: u32) -> bool {
    let (Some(cell), Some(key)) = (
        VIDEOS.with_borrow(|v| v.get(&handle).copied()),
        VideoKey::from_code(code),
    ) else {
        return false;
    };
    match cell.keys.handler(cell.index) {
        Some(handler) => {
            handler.run(key);
            true
        }
        None => false,
    }
}

fn unmount(handle: u32) {
    VIDEOS.with_borrow_mut(|v| v.remove(&handle));
    // Dropped outside the borrow: unmounting runs the cell's cleanups.
    let cell = MOUNTED.with_borrow_mut(|m| m.remove(&handle));
    drop(cell);
}

fn key(workspace: u32, cell: u32, key: String, shift: bool) -> bool {
    WORKSPACES
        .with_borrow(|w| w.get(&workspace).map(|(_, d)| *d))
        .is_some_and(|d| d.key(cell as usize, &key, shift))
}

fn reset(workspace: u32) {
    let gone = WORKSPACES.with_borrow_mut(|w| w.remove(&workspace));
    if let Some((owner, _)) = gone {
        owner.cleanup();
    }
}

/// Installs `window.oxideviewerMediaCell` (the binary's `main`).
pub fn start() {
    // This module does not share the app's memory: it reads the native host itself, for
    // `download::save` (WAV, ECG CSV, video) to reach the iPad app's share sheet.
    crate::host::browser::install();
    let api = Object::new();
    let put = |name: &str, f: JsValue| {
        let _ = Reflect::set(&api, &name.into(), &f);
    };
    put(
        "mountWaveform",
        Closure::<dyn Fn(HtmlElement, JsValue) -> u32>::new(mount_waveform).into_js_value(),
    );
    put(
        "mountVideo",
        Closure::<dyn Fn(HtmlElement, JsValue) -> u32>::new(mount_video).into_js_value(),
    );
    put(
        "setVideos",
        Closure::<dyn Fn(u32, JsValue)>::new(set_videos).into_js_value(),
    );
    put(
        "videoKey",
        Closure::<dyn Fn(u32, u32) -> bool>::new(video_key).into_js_value(),
    );
    put(
        "unmount",
        Closure::<dyn Fn(u32)>::new(unmount).into_js_value(),
    );
    put(
        "key",
        Closure::<dyn Fn(u32, u32, String, bool) -> bool>::new(key).into_js_value(),
    );
    put(
        "setLang",
        Closure::<dyn Fn(String)>::new(|code: String| apply_lang(&code)).into_js_value(),
    );
    put("reset", Closure::<dyn Fn(u32)>::new(reset).into_js_value());
    if let Some(window) = web_sys::window() {
        let _ = Reflect::set(&window, &API_GLOBAL.into(), &api);
    }
}
