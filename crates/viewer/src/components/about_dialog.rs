//! « À propos » of the top bar: the information button and its dialog
//! (licence, version, third-party notices, publisher, contact).

use leptos::prelude::*;

use crate::components::copy_button::CopyButton;
use crate::components::icons::{info_icon, logo_mark, wordmark};
use crate::components::settings_dialog::{VERSION, shown_version};
use crate::i18n::tr;

/// Address written to by anyone interested in OxideViewer.
pub const CONTACT_EMAIL: &str = "contact@alambec.com";

/// Information button of the top bar; opens the « À propos » dialog.
#[component]
pub fn AboutButton() -> impl IntoView {
    let open = RwSignal::new(false);
    view! {
        <button
            type="button"
            class="icon settings-toggle about-toggle"
            data-testid="about"
            aria-haspopup="dialog"
            aria-expanded=move || open.get().to_string()
            title=move || tr("À propos")
            aria-label=move || tr("À propos")
            on:click=move |_| open.update(|o| *o = !*o)
        >
            {info_icon()}
        </button>
        <AboutDialog open=open />
    }
}

/// The « À propos » dialog while `open`. Escape, a click outside or
/// « Fermer » close it.
#[component]
pub fn AboutDialog(open: RwSignal<bool>) -> impl IntoView {
    let close = move || open.set(false);
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if open.get_untracked() && ev.key() == "Escape" {
            ev.prevent_default();
            ev.stop_propagation();
            close();
        }
    });
    on_cleanup(move || keys.remove());
    let close_ref = NodeRef::<leptos::html::Button>::new();
    Effect::new(move |_| {
        if let Some(button) = close_ref.get() {
            let _ = button.focus();
        }
    });
    move || {
        open.get().then(|| {
            view! {
                <div class="modal-backdrop" data-testid="about-backdrop" on:click=move |_| close()>
                    <div
                        class="modal about-dialog"
                        role="dialog"
                        aria-modal="true"
                        aria-labelledby="about-title"
                        data-testid="about-dialog"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <div class="about-head">
                            {logo_mark()}
                            <div>
                                <h3 id="about-title">{wordmark()}</h3>
                                <p class="about-tagline">
                                    {move || tr("Visionneuse DICOM web, écrite en Rust et WebAssembly.")}
                                </p>
                            </div>
                        </div>
                        <dl class="settings-list">
                            <dt>{move || tr("Licence")}</dt>
                            <dd class="about-licence">
                                <span class="about-licence-badge" data-testid="about-licence">
                                    {move || tr("AGPL-3.0 ou commerciale")}
                                </span>
                                <span class="about-licence-summary" data-testid="about-licence-summary">
                                    {move || tr("Logiciel libre sous AGPL-3.0 ; licence commerciale d'Alambec Inc. sur demande.")}
                                </span>
                            </dd>
                            <dt>{move || tr("Version")}</dt>
                            <dd class="settings-version copyable">
                                <code data-testid="about-version">{move || shown_version(VERSION)}</code>
                                {(!VERSION.trim().is_empty()).then(|| view! {
                                    <CopyButton text=Signal::stored(VERSION.to_owned()) testid="about-version-copy" />
                                })}
                            </dd>
                            <dt>{move || tr("Composants tiers")}</dt>
                            <dd class="about-notices">
                                // THIRD-PARTY-NOTICES.txt at the repository root, copied into dist/ by trunk
                                // (scripts/third-party-notices.sh); a static file, not a route.
                                <a
                                    href=crate::base_path::href("/THIRD-PARTY-NOTICES.txt")
                                    target="_blank"
                                    rel="external noopener"
                                    data-testid="about-notices"
                                >
                                    {move || tr("Licences et mentions")}
                                </a>
                            </dd>
                        </dl>
                        <p class="about-research">
                            {move || tr("Outil de recherche uniquement : OxideViewer n'est pas un dispositif médical.")}
                        </p>
                        <div class="about-credits">
                            <p data-testid="about-company">{move || tr("Un logiciel d'Alambec Inc.")}</p>
                        </div>
                        <p class="about-contact" data-testid="about-contact">
                            {move || tr("Intéressé ? Écrivez-nous à")}
                            " "
                            <a href=format!("mailto:{CONTACT_EMAIL}") data-testid="about-email">{CONTACT_EMAIL}</a>
                            <CopyButton text=Signal::stored(CONTACT_EMAIL.to_owned()) testid="about-email-copy" />
                        </p>
                        <div class="modal-actions">
                            <button type="button" data-testid="about-close" node_ref=close_ref on:click=move |_| close()>
                                {move || tr("Fermer")}
                            </button>
                        </div>
                    </div>
                </div>
            }
        })
    }
}
