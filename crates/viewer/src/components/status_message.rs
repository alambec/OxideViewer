//! Outcome message of a panel (« Segmentation chargée : … », an export, a
//! failure) with a cross closing it.

use leptos::prelude::*;

use crate::i18n::tr;

/// The message of `status` (`Ok`: accent colour, `Err`: danger colour), if
/// any, with a cross clearing `status`. `testid` names the message; the cross
/// is `{testid}-close`.
#[component]
pub fn StatusMessage(
    status: RwSignal<Option<Result<String, String>>>,
    testid: &'static str,
) -> impl IntoView {
    move || {
        status.get().map(|result| {
            let (error, text) = match result {
                Ok(text) => (false, text),
                Err(text) => (true, text),
            };
            view! {
                <div class="seg-status status-message" class:error=error data-testid=testid role="status">
                    <span class="status-text">{text}</span>
                    <button
                        type="button"
                        class="icon status-close"
                        data-testid=format!("{testid}-close")
                        title=move || tr("Fermer")
                        aria-label=move || tr("Fermer")
                        on:click=move |_| status.set(None)
                    >
                        <svg class="btn-icon" viewBox="0 0 16 16" width="10" height="10" aria-hidden="true">
                            <path d="M3.5 3.5l9 9M12.5 3.5l-9 9" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" />
                        </svg>
                    </button>
                </div>
            }
        })
    }
}
