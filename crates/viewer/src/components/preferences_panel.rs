//! The « Affichage » and « Raccourcis » tabs of the settings (BF-28) with their actions
//! (« Exporter », « Importer », « Réinitialiser »), linked in the preferences' module
//! (`preferences_ui`) only; the app keeps the dialog's shell (`settings_dialog`).

use leptos::prelude::*;

use crate::components::confirm_dialog::{ConfirmDialog, Confirmation};
use crate::components::display_preferences::DisplayPreferences;
use crate::components::key_preferences::KeyPreferences;
use crate::i18n::{tr, trf};
use crate::preferences::{Preferences, Rejected, UserPreferences, rejected_list};

/// « 2026-12-05T10:00:00.000Z »: now, for the export.
fn now_iso() -> String {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::new_0().to_iso_string().into()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        String::new()
    }
}

/// What an import says: how many settings were kept, and those dropped.
pub fn import_message(kept: usize, rejected: &[Rejected]) -> String {
    if rejected.is_empty() {
        trf("{n} réglage(s) importé(s).", &[("n", kept.to_string())])
    } else {
        trf(
            "{n} réglage(s) importé(s) ; écartés : {list}.",
            &[("n", kept.to_string()), ("list", rejected_list(rejected))],
        )
    }
}

/// A tab of the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferencesTab {
    Display,
    Keys,
}

impl PreferencesTab {
    /// `"display"` / `"keys"`, as the app names them.
    pub fn parse(id: &str) -> Option<PreferencesTab> {
        match id {
            "display" => Some(PreferencesTab::Display),
            "keys" => Some(PreferencesTab::Keys),
            _ => None,
        }
    }
}

/// `tab` of `prefs`, then the actions.
#[component]
pub fn PreferencesPanel(prefs: UserPreferences, tab: PreferencesTab) -> impl IntoView {
    // « Réinitialiser » asks first.
    let pending = RwSignal::new(None::<Confirmation>);
    let status = RwSignal::new(None::<String>);
    let export = move |_| {
        let data = prefs.mine().export_json(&now_iso()).into_bytes();
        leptos::task::spawn_local(async move {
            let file = crate::download::DownloadFile {
                name: "oxideviewer-preferences.json".into(),
                mime: "application/json",
                data,
            };
            if let Err(e) = crate::download::save(vec![file]).await {
                status.set(Some(trf("Export impossible : {e}", &[("e", e)])));
            }
        });
    };
    let import = move |ev: leptos::ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&ev);
        leptos::task::spawn_local(async move {
            let file = input.files().and_then(|files| files.get(0));
            input.set_value("");
            let Some(file) = file else { return };
            if file.size() > crate::preferences::MAX_IMPORT_BYTES as f64 {
                status.set(Some(trf(
                    "Import refusé : {why}",
                    &[("why", tr(crate::preferences::refusal::TOO_LARGE).to_owned())],
                )));
                return;
            }
            let text = wasm_bindgen_futures::JsFuture::from(file.text())
                .await
                .ok()
                .and_then(|t| t.as_string())
                .unwrap_or_default();
            match Preferences::from_json(&text) {
                Ok((imported, rejected)) => {
                    let kept = imported.count();
                    prefs.replace(imported);
                    status.set(Some(import_message(kept, &rejected)));
                }
                Err(why) => status.set(Some(trf(
                    "Import refusé : {why}",
                    &[("why", tr(why).to_owned())],
                ))),
            }
        });
    };
    let on_reset = Callback::new(move |()| {
        prefs.reset();
        status.set(Some(
            tr("Préférences rendues aux valeurs par défaut.").to_owned(),
        ));
    });
    view! {
        <div class="preferences-panel">
            {match tab {
                PreferencesTab::Display => view! { <DisplayPreferences prefs=prefs /> }.into_any(),
                PreferencesTab::Keys => view! { <KeyPreferences prefs=prefs /> }.into_any(),
            }}
        </div>
        {move || prefs.save_failed.get().then(|| view! {
            <p class="pref-warning" data-testid="preferences-save-failed">
                {move || tr("Ce navigateur n'a pas pu enregistrer vos préférences : elles valent pour cette page seulement.")}
            </p>
        })}
        {move || status.get().map(|text| view! {
            <p class="pref-status" data-testid="preferences-import-status" role="status">{text}</p>
        })}
        <div class="settings-actions preferences-actions">
            <button type="button" data-testid="preferences-export" on:click=export>
                {move || tr("Exporter")}
            </button>
            <label class="button-like">
                {move || tr("Importer")}
                <input
                    type="file"
                    accept="application/json,.json"
                    class="visually-hidden"
                    data-testid="preferences-import"
                    on:change=import
                />
            </label>
            <button
                type="button"
                data-testid="preferences-reset"
                on:click=move |_| pending.set(Some(Confirmation {
                    title: tr("Réinitialiser les préférences").to_owned(),
                    message: tr("Rendre toutes vos préférences aux valeurs par défaut ? La langue ne change pas.").to_owned(),
                    confirm: tr("Réinitialiser").to_owned(),
                }))
            >
                {move || tr("Réinitialiser")}
            </button>
        </div>
        <ConfirmDialog pending=pending on_confirm=on_reset />
    }
}
