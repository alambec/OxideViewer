//! The preferences' interface (BF-28) as the app's module sees it: elements the
//! preferences' module (`preferences_ui`, binary `src/bin/preferences_ui.rs`) mounts its
//! tabs and the shortcuts' popup content in. The module is loaded the first time one is
//! shown (and fetched ahead when the pointer comes over the gear or the keyboard button:
//! [`prefetch`]), as `page_module` says; the protocol is `preferences_ui`'s.

use std::cell::RefCell;

use futures::FutureExt;
use futures::future::{LocalBoxFuture, Shared};
use js_sys::{Array, Function, Object, Reflect};
use leptos::html;
use leptos::prelude::*;
use send_wrapper::SendWrapper;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};

use crate::decode_worker::{WorkerFiles, set};
use crate::i18n::{lang, tr};
use crate::preferences::UserPreferences;
use crate::preferences_ui::API_GLOBAL;
use crate::shortcuts::ShortcutContext;

const PREFERENCES_UI: WorkerFiles = WorkerFiles {
    script: "preferences_ui.js",
    wasm: "preferences_ui_bg.wasm",
    version_meta: "meta[name=preferences-ui-version]",
};
/// Global the build hook gives the glue's init function to.
const INIT_GLOBAL: &str = "oxideviewerPreferencesUiInit";

type Loading = Shared<LocalBoxFuture<'static, Result<JsValue, String>>>;

thread_local! {
    static MODULE: RefCell<Option<Loading>> = const { RefCell::new(None) };
}

fn unavailable() -> String {
    tr("le module des préférences ne se charge pas").to_owned()
}

/// The module's functions, loading it the first time (again after a failure).
async fn module() -> Result<JsValue, String> {
    let loading = MODULE.with_borrow_mut(|m| {
        m.get_or_insert_with(|| {
            crate::page_module::load(&PREFERENCES_UI, INIT_GLOBAL, API_GLOBAL, unavailable)
                .boxed_local()
                .shared()
        })
        .clone()
    });
    let result = loading.await;
    if result.is_err() {
        MODULE.with_borrow_mut(|m| *m = None);
    }
    result
}

/// Starts loading the module (the pointer is over the gear or the keyboard button).
pub fn prefetch() {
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

/// What the module needs of `prefs`: the open record's user, the site's preferences, the
/// language.
fn base_props(prefs: Option<UserPreferences>) -> Object {
    let props = Object::new();
    if let Some(p) = prefs {
        if let Some(user) = p.user() {
            let user = user.map_or(JsValue::NULL, |u| JsValue::from_str(&u));
            let _ = Reflect::set(&props, &"user".into(), &user);
        }
        set(&props, "site", p.site().to_json());
    }
    set(&props, "lang", lang().code().to_owned());
    props
}

/// How a host mounts in the module: `(module's functions, element) → handle`.
type MountFn = SendWrapper<Box<dyn Fn(&JsValue, &web_sys::HtmlElement) -> u32>>;

/// Where the module is: loading, mounted (its handle), or why not.
#[derive(Debug, Clone, PartialEq)]
enum Mount {
    Loading,
    Mounted(u32),
    Failed(String),
}

/// An element the module mounts in once loaded, by `mount(api, element) → handle`;
/// unmounted with the host. While it loads, « Chargement… »; a failure is said.
#[component]
fn ModuleHost(mount: MountFn, #[prop(into)] class: String) -> impl IntoView {
    let host = NodeRef::<html::Div>::new();
    let state = RwSignal::new(Mount::Loading);
    let mount = SendWrapper::new(std::rc::Rc::new(mount.take()));
    Effect::new(move |_| {
        let Some(el) = host.get() else {
            return;
        };
        let mount = mount.clone();
        let el = SendWrapper::new(el);
        leptos::task::spawn_local(async move {
            match module().await {
                Ok(api) => {
                    // The host may have gone meanwhile.
                    if state.try_get_untracked().is_none() {
                        return;
                    }
                    let handle = mount(&api, &el);
                    state.set(Mount::Mounted(handle));
                }
                Err(e) => {
                    state.try_set(Mount::Failed(e));
                }
            }
        });
    });
    // The language follows the app's.
    Effect::new(move |_| {
        let code = lang().code();
        if matches!(state.get_untracked(), Mount::Mounted(_))
            && let Some(api) =
                MODULE.with_borrow(|m| m.as_ref().and_then(|l| l.peek().cloned()?.ok()))
        {
            call(&api, "setLang", &[JsValue::from_str(code)]);
        }
    });
    on_cleanup(move || {
        if let Some(Mount::Mounted(handle)) = state.try_get_untracked()
            && let Some(api) =
                MODULE.with_borrow(|m| m.as_ref().and_then(|l| l.peek().cloned()?.ok()))
        {
            call(&api, "unmount", &[JsValue::from(handle)]);
        }
    });
    view! {
        {move || match state.get() {
            Mount::Loading => Some(view! {
                <p class="pref-help module-loading" data-testid="preferences-loading">{move || tr("Chargement…")}</p>
            }.into_any()),
            Mount::Failed(e) => Some(view! {
                <p class="pref-warning" data-testid="preferences-unavailable">{e}</p>
            }.into_any()),
            Mount::Mounted(_) => None,
        }}
        <div class=class node_ref=host></div>
    }
}

/// Tab `tab` (`"display"`, `"keys"`) of the settings, with its actions.
#[component]
pub fn PreferencesHost(prefs: UserPreferences, tab: &'static str) -> impl IntoView {
    let mount = move |api: &JsValue, el: &web_sys::HtmlElement| -> u32 {
        let props = base_props(Some(prefs));
        set(&props, "tab", tab.to_owned());
        call(api, "mountPreferences", &[el.into(), props.into()])
            .as_f64()
            .unwrap_or(0.0) as u32
    };
    view! { <ModuleHost mount=SendWrapper::new(Box::new(mount)) class="preferences-host" /> }
}

/// The shortcuts' popup content: `context` the active cell's, `on_edit` opens the settings
/// on « Raccourcis », `on_close` closes the popup.
#[component]
pub fn ShortcutsHost(
    prefs: Option<UserPreferences>,
    context: Option<ShortcutContext>,
    on_edit: Callback<()>,
    on_close: Callback<()>,
) -> impl IntoView {
    let mount = move |api: &JsValue, el: &web_sys::HtmlElement| -> u32 {
        let props = base_props(prefs);
        if let Some(c) = context {
            set(&props, "context", c.id().to_owned());
        }
        let edit = Closure::<dyn Fn()>::new(move || on_edit.run(())).into_js_value();
        let close = Closure::<dyn Fn()>::new(move || on_close.run(())).into_js_value();
        let _ = Reflect::set(&props, &"onEdit".into(), &edit);
        let _ = Reflect::set(&props, &"onClose".into(), &close);
        call(api, "mountShortcuts", &[el.into(), props.into()])
            .as_f64()
            .unwrap_or(0.0) as u32
    };
    view! { <ModuleHost mount=SendWrapper::new(Box::new(mount)) class="shortcuts-host" /> }
}
