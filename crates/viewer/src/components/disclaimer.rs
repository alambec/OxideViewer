//! Warning shown on the first launch of the viewer in a browser: OxideViewer
//! is not a medical device and is for research only. Once acknowledged, it
//! is not shown again in this browser (`localStorage`).

use leptos::prelude::*;

use crate::i18n::{Lang, lang, set_lang, tr};

/// `localStorage` key remembering that the warning was acknowledged.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const STORAGE_KEY: &str = "oxideviewer.researchDisclaimer";
/// Stored value; a new wording can raise it to show the warning again.
const ACKNOWLEDGED: &str = "1";

/// Whether a stored value means the current warning was acknowledged.
pub fn acknowledged(stored: Option<&str>) -> bool {
    stored == Some(ACKNOWLEDGED)
}

fn stored() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        leptos::prelude::window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(STORAGE_KEY).ok().flatten())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

fn remember() {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = leptos::prelude::window().local_storage().ok().flatten() {
        let _ = storage.set_item(STORAGE_KEY, ACKNOWLEDGED);
    }
}

/// The warning, over the whole app, until acknowledged.
#[component]
pub fn ResearchDisclaimer() -> impl IntoView {
    let shown = RwSignal::new(!acknowledged(stored().as_deref()));
    let accept = move || {
        remember();
        shown.set(false);
    };
    let accept_ref = NodeRef::<leptos::html::Button>::new();
    Effect::new(move |_| {
        if let Some(button) = accept_ref.get() {
            let _ = button.focus();
        }
    });
    let lang_button = move |l: Lang| {
        view! {
            <button
                type="button"
                class="disclaimer-lang"
                class:active=move || lang() == l
                aria-pressed=move || (lang() == l).to_string()
                data-testid=format!("disclaimer-lang-{}", l.code())
                on:click=move |_| set_lang(l)
            >
                {l.label()}
            </button>
        }
    };
    move || {
        shown.get().then(|| {
            view! {
                <div class="modal-backdrop disclaimer-backdrop" data-testid="disclaimer">
                    <div
                        class="modal disclaimer"
                        role="alertdialog"
                        aria-modal="true"
                        aria-labelledby="disclaimer-title"
                        aria-describedby="disclaimer-text"
                    >
                        <div class="disclaimer-head">
                            <svg class="disclaimer-icon" viewBox="0 0 24 24" width="28" height="28" aria-hidden="true">
                                <path
                                    d="M12 2.8L1.8 20.5h20.4L12 2.8z"
                                    fill="none"
                                    stroke="currentColor"
                                    stroke-width="1.8"
                                    stroke-linejoin="round"
                                />
                                <path d="M12 9.5v5" stroke="currentColor" stroke-width="2" stroke-linecap="round" />
                                <circle cx="12" cy="17.6" r="1.2" fill="currentColor" />
                            </svg>
                            <h3 id="disclaimer-title">{move || tr("Outil de recherche uniquement")}</h3>
                            <div class="disclaimer-langs" role="group" aria-label=move || tr("Langue")>
                                {Lang::ALL.map(lang_button).to_vec()}
                            </div>
                        </div>
                        <div id="disclaimer-text" class="disclaimer-text">
                            <p>
                                {move || tr("OxideViewer n'est pas un dispositif médical : il n'a ni marquage CE ni aucune autre certification ou autorisation (FDA, UKCA…), et ne doit pas servir au diagnostic, au traitement ni à aucune décision clinique.")}
                            </p>
                            <p>
                                <strong>{move || tr("Il ne doit être utilisé qu'à des fins de recherche.")}</strong>
                            </p>
                        </div>
                        <div class="modal-actions">
                            <button
                                type="button"
                                class="primary"
                                data-testid="disclaimer-accept"
                                node_ref=accept_ref
                                on:click=move |_| accept()
                            >
                                {move || tr("J'ai compris")}
                            </button>
                        </div>
                    </div>
                </div>
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_acknowledgement_hides_the_warning() {
        assert!(acknowledged(Some("1")));
        assert!(!acknowledged(None));
        assert!(!acknowledged(Some("")));
        assert!(!acknowledged(Some("0")));
    }
}
