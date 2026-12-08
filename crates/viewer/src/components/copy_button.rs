//! Small icon button copying a text to the clipboard, shown at the right of a
//! value (tag browser, structured report document). The icon turns into a
//! check mark for a moment once the text is copied.

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

use crate::i18n::tr;

/// How long the check mark stays after a copy, in milliseconds.
const COPIED_MS: u64 = 1200;

/// Copy icon: two overlapping sheets.
pub fn copy_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
            <rect x="5.5" y="5.5" width="8.5" height="8.5" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.4" />
            <path
                d="M10.5 3.5V3a1.5 1.5 0 0 0-1.5-1.5H3A1.5 1.5 0 0 0 1.5 3v6A1.5 1.5 0 0 0 3 10.5h.5"
                fill="none"
                stroke="currentColor"
                stroke-width="1.4"
                stroke-linecap="round"
            />
        </svg>
    }
}

/// Check mark shown once copied.
fn check_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
            <path
                d="M3 8.5l3.2 3L13 4.5"
                fill="none"
                stroke="currentColor"
                stroke-width="1.8"
                stroke-linecap="round"
                stroke-linejoin="round"
            />
        </svg>
    }
}

/// Icon button copying `text` to the clipboard. `testid` names it for the
/// end-to-end tests.
#[component]
pub fn CopyButton(
    /// The text copied.
    #[prop(into)]
    text: Signal<String>,
    #[prop(optional, into)] testid: Option<String>,
) -> impl IntoView {
    let copied = RwSignal::new(false);
    let on_click = move |ev: leptos::ev::MouseEvent| {
        ev.stop_propagation();
        ev.prevent_default();
        let value = text.get_untracked();
        wasm_bindgen_futures::spawn_local(async move {
            if copy_text(&value).await {
                copied.set(true);
                set_timeout(
                    move || {
                        if !copied.is_disposed() {
                            copied.set(false);
                        }
                    },
                    std::time::Duration::from_millis(COPIED_MS),
                );
            }
        });
    };
    view! {
        <button
            type="button"
            class="icon copy-button"
            class:copied=move || copied.get()
            data-testid=testid.unwrap_or_else(|| "copy-button".to_owned())
            title=move || if copied.get() { tr("Copié") } else { tr("Copier") }
            aria-label=move || tr("Copier")
            on:click=on_click
        >
            {move || if copied.get() { check_icon().into_any() } else { copy_icon().into_any() }}
        </button>
    }
}

/// Copies `text` to the clipboard: the asynchronous Clipboard API when the
/// page has it (secure contexts), else a hidden text area and
/// `document.execCommand("copy")`. True when the copy worked.
pub async fn copy_text(text: &str) -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    let clipboard = js_sys::Reflect::get(&window.navigator(), &"clipboard".into()).ok();
    if let Some(clipboard) = clipboard.filter(|c| !c.is_undefined() && !c.is_null()) {
        let clipboard: web_sys::Clipboard = clipboard.unchecked_into();
        if JsFuture::from(clipboard.write_text(text)).await.is_ok() {
            return true;
        }
    }
    copy_with_text_area(&window, text)
}

/// Fallback of `copy_text` outside secure contexts.
fn copy_with_text_area(window: &web_sys::Window, text: &str) -> bool {
    let Some(document) = window.document() else {
        return false;
    };
    let Some(body) = document.body() else {
        return false;
    };
    let Ok(area) = document.create_element("textarea") else {
        return false;
    };
    let area: web_sys::HtmlTextAreaElement = area.unchecked_into();
    area.set_value(text);
    let _ = area.set_attribute("readonly", "");
    let _ = area.set_attribute("style", "position:fixed;top:-1000px;opacity:0");
    if body.append_child(&area).is_err() {
        return false;
    }
    area.select();
    let ok = document
        .dyn_ref::<web_sys::HtmlDocument>()
        .and_then(|d| d.exec_command("copy").ok())
        .unwrap_or(false);
    area.remove();
    ok
}
