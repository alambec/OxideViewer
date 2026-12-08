//! The « Raccourcis clavier » popup (BF-28): a keyboard button of the top bar and `?` open
//! it anywhere but in a text field. Its content, every key of the viewer as the key table
//! has them now, filtered first on what the active cell shows (`ShortcutsState::context`,
//! kept by the viewer), is the preferences' module's (`components::shortcuts_panel`, mounted
//! by `preferences_host::ShortcutsHost`); this is its shell. Read only: « Modifier les
//! raccourcis… » opens the settings on « Raccourcis ».

use leptos::prelude::*;

use crate::components::settings_dialog::{SettingsDialogState, SettingsTab};
use crate::i18n::{tr, trf};
use crate::preferences::UserPreferences;
use crate::preferences_host::ShortcutsHost;
use crate::shortcuts::ShortcutContext;

/// Whether the popup is open, and what the active cell of the viewer shows (context,
/// `Copy`): `None` outside the viewer.
#[derive(Debug, Clone, Copy)]
pub struct ShortcutsState {
    pub open: RwSignal<bool>,
    pub context: RwSignal<Option<ShortcutContext>>,
}

impl Default for ShortcutsState {
    fn default() -> ShortcutsState {
        ShortcutsState::new()
    }
}

impl ShortcutsState {
    pub fn new() -> ShortcutsState {
        ShortcutsState {
            open: RwSignal::new(false),
            context: RwSignal::new(None),
        }
    }
}

/// Whether a key typed in `target` belongs to it: text fields, menus and text areas keep
/// every key (`?` typed in a search field is a question mark).
fn typed_in_a_field(target: Option<web_sys::EventTarget>) -> bool {
    use wasm_bindgen::JsCast;
    target
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .is_some_and(|e| match e.tag_name().as_str() {
            "TEXTAREA" | "SELECT" => true,
            "INPUT" => !matches!(
                e.get_attribute("type")
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str(),
                "range" | "checkbox" | "radio" | "button" | "color"
            ),
            _ => e
                .get_attribute("contenteditable")
                .is_some_and(|v| v != "false"),
        })
}

fn keyboard_icon() -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 24 24" width="18" height="18" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
            <rect x="2" y="6" width="20" height="12" rx="2" />
            <path d="M6 10h.01M9.5 10h.01M13 10h.01M16.5 10h.01M6 13.5h.01M18 13.5h.01M8.5 15.5h7M9.5 13.5h5" />
        </svg>
    }
}

/// The keyboard button of the top bar, and its popup.
#[component]
pub fn ShortcutsButton() -> impl IntoView {
    let state = use_context::<ShortcutsState>().unwrap_or_default();
    let open = state.open;
    // `?` anywhere but in a field (Shift + `/` on QWERTY, Shift + `,` on AZERTY: the same
    // `KeyboardEvent.key`). Registered before the viewer's handler: it never sees the key.
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() != "?" || ev.ctrl_key() || ev.meta_key() || typed_in_a_field(ev.target()) {
            return;
        }
        ev.prevent_default();
        ev.stop_immediate_propagation();
        if !ev.repeat() {
            open.update(|o| *o = !*o);
        }
    });
    on_cleanup(move || keys.remove());
    let label = move || trf("Raccourcis clavier ({key})", &[("key", "?".to_owned())]);
    view! {
        <button
            type="button"
            class="icon settings-toggle shortcuts-toggle"
            data-testid="shortcuts"
            aria-haspopup="dialog"
            aria-expanded=move || open.get().to_string()
            title=label
            aria-label=move || tr("Raccourcis clavier")
            on:click=move |_| open.update(|o| *o = !*o)
            // The preferences' module, which draws the popup, fetched ahead of the click.
            on:pointerenter=|_| crate::preferences_host::prefetch()
            on:focus=|_| crate::preferences_host::prefetch()
        >
            {keyboard_icon()}
        </button>
        <ShortcutsDialog state=state />
    }
}

/// The popup while `state.open`: its shell (backdrop, Escape); its content is the
/// preferences' module's (`ShortcutsHost`).
#[component]
pub fn ShortcutsDialog(state: ShortcutsState) -> impl IntoView {
    let open = state.open;
    let close = move || open.set(false);
    let preferences = use_context::<UserPreferences>();
    let settings = use_context::<SettingsDialogState>();
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if open.get_untracked() && ev.key() == "Escape" {
            ev.prevent_default();
            ev.stop_immediate_propagation();
            close();
        }
    });
    on_cleanup(move || keys.remove());
    let on_close = Callback::new(move |()| close());
    let on_edit = Callback::new(move |()| {
        close();
        if let Some(s) = settings {
            s.open_on(SettingsTab::Keys);
        }
    });
    move || {
        open.get().then(|| {
            // Each opening starts on what the active cell shows.
            let context = state.context.get_untracked();
            view! {
                <div class="modal-backdrop" data-testid="shortcuts-backdrop" on:click=move |_| close()>
                    <div
                        class="modal shortcuts-dialog"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="shortcuts-title"
                        aria-label=move || tr("Raccourcis clavier")
                        data-testid="shortcuts-dialog"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <ShortcutsHost prefs=preferences context=context on_edit=on_edit on_close=on_close />
                    </div>
                </div>
            }
        })
    }
}
