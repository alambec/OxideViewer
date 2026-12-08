//! Settings of the top bar: the gear button and its dialog: « Général » (interface
//! language, version of OxideViewer), « Affichage » and « Raccourcis » (user preferences,
//! BF-28), with « Exporter », « Importer » and « Réinitialiser ».

use leptos::prelude::*;

use crate::components::copy_button::CopyButton;
use crate::components::icons::gear_icon;
use crate::i18n::{Lang, lang, set_lang, tr};
use crate::preferences::UserPreferences;
use crate::preferences_host::PreferencesHost;

/// Version of this build: the git tag of the commit, else its short id
/// (`build.rs`); empty when unknown.
pub const VERSION: &str = env!("OXIDEVIEWER_VERSION");

/// The version shown: `VERSION`, else « inconnue ».
pub fn shown_version(version: &str) -> String {
    match version.trim() {
        "" => tr("inconnue").to_owned(),
        v => v.to_owned(),
    }
}

/// A tab of the settings dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    /// Language, version, the iPad app's server.
    #[default]
    General,
    /// Opening window, tool, synchronisations, segmentations, 3D (BF-28).
    Display,
    /// The keys (BF-28).
    Keys,
}

impl SettingsTab {
    const ALL: [SettingsTab; 3] = [
        SettingsTab::General,
        SettingsTab::Display,
        SettingsTab::Keys,
    ];

    /// `settings-tab-{id}`.
    fn id(self) -> &'static str {
        match self {
            SettingsTab::General => "general",
            SettingsTab::Display => "display",
            SettingsTab::Keys => "keys",
        }
    }

    fn label(self) -> &'static str {
        match self {
            SettingsTab::General => "Général",
            SettingsTab::Display => "Affichage",
            SettingsTab::Keys => "Raccourcis",
        }
    }
}

/// Whether the settings dialog is open, and on which tab (context, `Copy`): the gear opens
/// it on « Général », the shortcuts' popup on « Raccourcis ».
#[derive(Debug, Clone, Copy)]
pub struct SettingsDialogState {
    pub open: RwSignal<bool>,
    pub tab: RwSignal<SettingsTab>,
}

impl Default for SettingsDialogState {
    fn default() -> SettingsDialogState {
        SettingsDialogState::new()
    }
}

impl SettingsDialogState {
    pub fn new() -> SettingsDialogState {
        SettingsDialogState {
            open: RwSignal::new(false),
            tab: RwSignal::new(SettingsTab::General),
        }
    }

    /// Opens the dialog on `tab`.
    pub fn open_on(&self, tab: SettingsTab) {
        self.tab.set(tab);
        self.open.set(true);
    }
}

/// Gear button of the top bar; opens the settings dialog.
#[component]
pub fn SettingsButton() -> impl IntoView {
    let state = use_context::<SettingsDialogState>().unwrap_or_default();
    let open = state.open;
    view! {
        <button
            type="button"
            class="icon settings-toggle"
            data-testid="settings"
            aria-haspopup="dialog"
            aria-expanded=move || open.get().to_string()
            title=move || tr("Paramètres")
            aria-label=move || tr("Paramètres")
            on:click=move |_| {
                if open.get_untracked() {
                    open.set(false);
                } else {
                    state.open_on(SettingsTab::General);
                }
            }
        >
            {gear_icon()}
        </button>
        <SettingsDialog state=state />
    }
}

/// The settings dialog while open: « Général » (language, version), and once someone is
/// known « Affichage » and « Raccourcis » (BF-28), mounted by the preferences' module with
/// their « Exporter », « Importer » and « Réinitialiser » (`preferences_host`). Escape, a
/// click outside or « Fermer » close it.
#[component]
pub fn SettingsDialog(state: SettingsDialogState) -> impl IntoView {
    let (open, tab) = (state.open, state.tab);
    let close = move || open.set(false);
    let preferences = use_context::<UserPreferences>();
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        // A confirmation of the preferences' module (« Réinitialiser ») takes its Escape.
        let confirming = document()
            .query_selector("[data-testid=confirm-dialog]")
            .ok()
            .flatten()
            .is_some();
        if open.get_untracked() && !confirming && ev.key() == "Escape" {
            ev.prevent_default();
            ev.stop_propagation();
            close();
        }
    });
    on_cleanup(move || keys.remove());
    let select_ref = NodeRef::<leptos::html::Select>::new();
    // The keyboard starts on the language menu, but not on a touch screen: there, focusing a
    // <select> opens the system's picker (iPad), and the next tap would choose a language.
    Effect::new(move |_| {
        if let Some(select) = select_ref.get()
            && !coarse_pointer()
        {
            let _ = select.focus();
        }
    });
    let general = move || {
        view! {
            <dl class="settings-list">
                <dt><label for="settings-lang">{move || tr("Langue")}</label></dt>
                <dd>
                    <select
                        id="settings-lang"
                        data-testid="lang"
                        node_ref=select_ref
                        prop:value=move || lang().code()
                        on:change=move |ev| {
                            if let Some(l) = Lang::parse(&event_target_value(&ev)) {
                                set_lang(l);
                            }
                        }
                    >
                        {Lang::ALL.into_iter().map(|l| view! {
                            <option value=l.code() prop:selected=move || lang() == l>{l.name()}</option>
                        }).collect_view()}
                    </select>
                </dd>
                <dt>{move || tr("Version d'OxideViewer")}</dt>
                <dd class="settings-version copyable">
                    <code data-testid="app-version">{move || shown_version(VERSION)}</code>
                    {(!VERSION.trim().is_empty()).then(|| view! {
                        <CopyButton text=Signal::stored(VERSION.to_owned()) testid="app-version-copy" />
                    })}
                </dd>
                {host_rows(close)}
            </dl>
        }
    };
    let body = move || match (tab.get(), preferences.filter(|p| p.is_open())) {
        (SettingsTab::General, _) => general().into_any(),
        (_, None) => view! {
            <p class="pref-help" data-testid="preferences-signed-out">
                {move || tr("Connectez-vous pour régler vos préférences.")}
            </p>
        }
        .into_any(),
        (SettingsTab::Display, Some(p)) => {
            view! { <PreferencesHost prefs=p tab="display" /> }.into_any()
        }
        (SettingsTab::Keys, Some(p)) => view! { <PreferencesHost prefs=p tab="keys" /> }.into_any(),
    };
    move || {
        open.get().then(|| {
            view! {
                <div class="modal-backdrop" data-testid="settings-backdrop" on:click=move |_| close()>
                    <div
                        class="modal settings-dialog"
                        class:settings-wide=move || tab.get() != SettingsTab::General
                        role="dialog"
                        aria-modal="true"
                        aria-label=move || tr("Paramètres")
                        data-testid="settings-dialog"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <h3>{move || tr("Paramètres")}</h3>
                        {preferences.is_some().then(|| view! {
                            <div class="settings-tabs" role="tablist">
                                {SettingsTab::ALL.into_iter().map(|t| view! {
                                    <button
                                        type="button"
                                        role="tab"
                                        data-testid=format!("settings-tab-{}", t.id())
                                        class:active=move || tab.get() == t
                                        aria-selected=move || (tab.get() == t).to_string()
                                        on:click=move |_| tab.set(t)
                                        // The preferences' module, fetched ahead of the click.
                                        on:pointerenter=move |_| {
                                            if t != SettingsTab::General {
                                                crate::preferences_host::prefetch();
                                            }
                                        }
                                    >
                                        {move || tr(t.label())}
                                    </button>
                                }).collect_view()}
                            </div>
                        })}
                        <div class="settings-body">{body}</div>
                        // A write of the app's own (a synchronisation of the toolbar) refused.
                        {move || (tab.get() == SettingsTab::General
                            && preferences.is_some_and(|p| p.save_failed.get()))
                            .then(|| view! {
                                <p class="pref-warning" data-testid="preferences-save-failed">
                                    {move || tr("Ce navigateur n'a pas pu enregistrer vos préférences : elles valent pour cette page seulement.")}
                                </p>
                            })}
                        <div class="modal-actions settings-actions">
                            <button type="button" data-testid="settings-close" on:click=move |_| close()>
                                {move || tr("Fermer")}
                            </button>
                        </div>
                    </div>
                </div>
            }
        })
    }
}

/// A finger is the main pointer (`(pointer: coarse)`): tablets, the iPad app.
fn coarse_pointer() -> bool {
    window()
        .match_media("(pointer: coarse)")
        .ok()
        .flatten()
        .is_some_and(|query| query.matches())
}

/// Under the iPad app: its server, with « Changer… » (the app's own server sheet), and the
/// app's version for support. Nothing without a host offering `settings`.
fn host_rows(close: impl Fn() + Copy + Send + Sync + 'static) -> Option<impl IntoView> {
    let host =
        crate::host::browser::current().filter(|host| host.has(crate::host::Feature::Settings))?;
    let server = window().location().host().unwrap_or_default();
    Some(view! {
        <dt>{move || tr("Serveur")}</dt>
        <dd class="settings-server">
            <code>{server}</code>
            " "
            <button
                type="button"
                data-testid="host-server"
                on:click=move |_| {
                    close();
                    // The host's sheet says itself what went wrong.
                    leptos::task::spawn_local(async {
                        let _ = crate::host::browser::call("serverSettings", serde_json::json!({}))
                            .await;
                    });
                }
            >
                {move || tr("Changer…")}
            </button>
        </dd>
        <dt>{move || tr("Application iPad")}</dt>
        <dd><code data-testid="host-app-version">{host.app_version}</code></dd>
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;

    #[test]
    fn tab_labels_are_translated() {
        for t in SettingsTab::ALL {
            assert!(crate::i18n::has_english(t.label()), "{}", t.label());
        }
    }

    #[test]
    fn version_or_unknown() {
        set_lang(Lang::Fr);
        assert_eq!(shown_version(" v1.2 "), "v1.2");
        assert_eq!(shown_version(""), "inconnue");
    }
}
