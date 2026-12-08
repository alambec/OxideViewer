//! The preferences' interface module (BF-28): the `preferences_ui` binary, a wasm module of
//! the page loaded the first time the user opens « Paramètres › Affichage / Raccourcis » or
//! the « Raccourcis clavier » popup (`preferences_host`, `page_module`). Those tabs and the
//! popup's content (`components::{preferences_panel, display_preferences, key_preferences,
//! shortcuts_panel}`, `shortcuts`) are linked here, never in the app's module, which every
//! session loads.
//!
//! The module reads and writes the user's record in this browser's `localStorage` itself,
//! with a `UserPreferences` of its own: each side announces what it wrote by the page's
//! `oxideviewer-preferences` event, and the other reads it again (`preferences::browser`).
//!
//! The app reaches the module through `window.oxideviewerPreferencesUi`, installed by
//! [`start`]:
//!
//! - `mountPreferences(element, props) → handle`: tab `props.tab` (`"display"`, `"keys"`)
//!   mounted in `element`;
//! - `mountShortcuts(element, props) → handle`: the popup's content, `props.context` the
//!   active cell's (`ShortcutContext::id`, or null), `props.onEdit()` and `props.onClose()`
//!   the app's;
//! - both with `props.user` (the open record's user id, null: anonymous; absent: nobody
//!   known yet), `props.site` (the site's preferences as JSON) and `props.lang`;
//! - `unmount(handle)`, `setLang(code)`.

use std::cell::RefCell;
use std::collections::HashMap;

use js_sys::{Function, Object, Reflect};
use leptos::prelude::*;
use send_wrapper::SendWrapper;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;
use web_sys::HtmlElement;

use crate::components::preferences_panel::{PreferencesPanel, PreferencesTab};
use crate::components::shortcuts_panel::ShortcutsPanel;
use crate::decode_worker::get;
use crate::i18n::{Lang, lang, set_lang};
use crate::preferences::{Preferences, UserPreferences};
use crate::shortcuts::ShortcutContext;

/// Property of `window` holding the module's functions.
pub const API_GLOBAL: &str = "oxideviewerPreferencesUi";

thread_local! {
    static MOUNTED: RefCell<HashMap<u32, Box<dyn std::any::Any>>> = RefCell::new(HashMap::new());
    static NEXT_HANDLE: RefCell<u32> = const { RefCell::new(0) };
}

fn next_handle() -> u32 {
    NEXT_HANDLE.with_borrow_mut(|n| {
        *n += 1;
        *n
    })
}

fn apply_lang(code: &str) {
    if let Some(l) = Lang::parse(code)
        && l != lang()
    {
        set_lang(l);
    }
}

/// The preferences the props describe: the site's, and the user's record opened when
/// someone is known.
fn preferences_of(props: &JsValue) -> UserPreferences {
    let prefs = UserPreferences::new();
    let site = get(props, "site")
        .as_string()
        .and_then(|text| Preferences::from_json(&text).ok())
        .map(|(p, _)| p)
        .unwrap_or_default();
    prefs.set_site(site);
    let user = get(props, "user");
    if !user.is_undefined() {
        prefs.open_for(user.as_string().as_deref());
    }
    prefs
}

/// A function of the props, as a callback.
fn callback(props: &JsValue, name: &str) -> Callback<()> {
    let f = SendWrapper::new(get(props, name).dyn_into_function());
    Callback::new(move |()| {
        if let Some(f) = f.as_ref() {
            let _ = f.call0(&JsValue::NULL);
        }
    })
}

trait IntoFunction {
    fn dyn_into_function(self) -> Option<Function>;
}

impl IntoFunction for JsValue {
    fn dyn_into_function(self) -> Option<Function> {
        use wasm_bindgen::JsCast;
        self.dyn_into::<Function>().ok()
    }
}

fn mount_preferences(el: HtmlElement, props: JsValue) -> u32 {
    apply_lang(&get(&props, "lang").as_string().unwrap_or_default());
    let Some(tab) = get(&props, "tab")
        .as_string()
        .and_then(|t| PreferencesTab::parse(&t))
    else {
        return 0;
    };
    let props = SendWrapper::new(props);
    let handle = leptos::mount::mount_to(el, move || {
        let prefs = preferences_of(&props);
        view! { <PreferencesPanel prefs=prefs tab=tab /> }
    });
    let id = next_handle();
    MOUNTED.with_borrow_mut(|m| m.insert(id, Box::new(handle)));
    id
}

fn mount_shortcuts(el: HtmlElement, props: JsValue) -> u32 {
    apply_lang(&get(&props, "lang").as_string().unwrap_or_default());
    let context = get(&props, "context")
        .as_string()
        .and_then(|id| ShortcutContext::ALL.into_iter().find(|c| c.id() == id));
    let (on_edit, on_close) = (callback(&props, "onEdit"), callback(&props, "onClose"));
    let props = SendWrapper::new(props);
    let handle = leptos::mount::mount_to(el, move || {
        let prefs = preferences_of(&props);
        view! { <ShortcutsPanel prefs=prefs context=context on_edit=on_edit on_close=on_close /> }
    });
    let id = next_handle();
    MOUNTED.with_borrow_mut(|m| m.insert(id, Box::new(handle)));
    id
}

fn unmount(handle: u32) {
    // Dropped outside the borrow: unmounting runs the cleanups.
    let mounted = MOUNTED.with_borrow_mut(|m| m.remove(&handle));
    drop(mounted);
}

/// Installs `window.oxideviewerPreferencesUi` (the binary's `main`).
pub fn start() {
    // This module does not share the app's memory: it reads the native host itself, for
    // `download::save` (the export) to reach the iPad app's share sheet.
    crate::host::browser::install();
    let api = Object::new();
    let put = |name: &str, f: JsValue| {
        let _ = Reflect::set(&api, &name.into(), &f);
    };
    put(
        "mountPreferences",
        Closure::<dyn Fn(HtmlElement, JsValue) -> u32>::new(mount_preferences).into_js_value(),
    );
    put(
        "mountShortcuts",
        Closure::<dyn Fn(HtmlElement, JsValue) -> u32>::new(mount_shortcuts).into_js_value(),
    );
    put(
        "unmount",
        Closure::<dyn Fn(u32)>::new(unmount).into_js_value(),
    );
    put(
        "setLang",
        Closure::<dyn Fn(String)>::new(|code: String| apply_lang(&code)).into_js_value(),
    );
    if let Some(window) = web_sys::window() {
        let _ = Reflect::set(&window, &API_GLOBAL.into(), &api);
    }
}
