//! Second wasm modules of the page, loaded on demand: the media cells (`media_host`,
//! BF-13) and the preferences' interface (`preferences_host`, BF-28). Each is a binary of
//! this crate built by trunk as a worker (for its unhashed `no-modules` glue), loaded by a
//! `<script>` of the same origin (the CSP needs no change), then its wasm; both versioned by
//! its `<meta name="…-version">` (`hooks/worker-version.sh`, which also gives the glue's
//! init function to `window`). Each runs a Leptos of its own, mounted in elements the app
//! gives; the app reaches it through the functions it puts on `window`.

use std::cell::RefCell;
use std::rc::Rc;

use futures::channel::oneshot;
use js_sys::{Function, Object, Promise, Reflect};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::decode_worker::{WorkerFiles, app_url, set};

/// Loads the module of `files`: its glue by a `<script>` element, then its wasm through the
/// init function the glue gave to `window[init_global]`; its functions are then
/// `window[api_global]`. `unavailable`: the message of any failure.
pub(crate) async fn load(
    files: &WorkerFiles,
    init_global: &str,
    api_global: &str,
    unavailable: fn() -> String,
) -> Result<JsValue, String> {
    let window = web_sys::window().ok_or_else(unavailable)?;
    let document = window.document().ok_or_else(unavailable)?;
    let script_url = app_url(files.script, files).ok_or_else(unavailable)?;
    let wasm_url = app_url(files.wasm, files).ok_or_else(unavailable)?;
    let script = document
        .create_element("script")
        .map_err(|_| unavailable())?;
    let _ = script.set_attribute("src", &script_url);
    let (tx, rx) = oneshot::channel::<bool>();
    let tx = Rc::new(RefCell::new(Some(tx)));
    let done = |ok: bool| {
        let tx = tx.clone();
        Closure::<dyn FnMut()>::new(move || {
            if let Some(tx) = tx.borrow_mut().take() {
                let _ = tx.send(ok);
            }
        })
    };
    let (on_load, on_error) = (done(true), done(false));
    let _ = script.add_event_listener_with_callback("load", on_load.as_ref().unchecked_ref());
    let _ = script.add_event_listener_with_callback("error", on_error.as_ref().unchecked_ref());
    let body = document.body().ok_or_else(unavailable)?;
    body.append_child(&script).map_err(|_| unavailable())?;
    let loaded = rx.await.unwrap_or(false);
    drop((on_load, on_error));
    if !loaded {
        return Err(unavailable());
    }
    let init: Function = Reflect::get(&window, &init_global.into())
        .ok()
        .and_then(|f| f.dyn_into().ok())
        .ok_or_else(unavailable)?;
    let options = Object::new();
    set(&options, "module_or_path", wasm_url);
    let started = init
        .call1(&JsValue::NULL, &options)
        .map_err(|_| unavailable())?;
    JsFuture::from(Promise::from(started))
        .await
        .map_err(|_| unavailable())?;
    Reflect::get(&window, &api_global.into())
        .ok()
        .filter(|api| api.is_object())
        .ok_or_else(unavailable)
}
