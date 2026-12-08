//! Modal asking to confirm an action that loses something (removing a
//! segmentation or a structure set), in the app's style rather than the
//! browser's `confirm()`.

use leptos::prelude::*;

use crate::i18n::tr;

/// What a `ConfirmDialog` asks: shown while `Some`.
#[derive(Clone, Debug, PartialEq)]
pub struct Confirmation {
    pub title: String,
    pub message: String,
    /// Label of the confirming button (a verb: « Retirer »).
    pub confirm: String,
}

/// The dialog of `pending` while it is `Some`: « Annuler » (or Escape, or a
/// click outside) clears it, the confirming button (or Enter) runs
/// `on_confirm` then clears it.
#[component]
pub fn ConfirmDialog(
    pending: RwSignal<Option<Confirmation>>,
    on_confirm: Callback<()>,
) -> impl IntoView {
    let cancel = move || pending.set(None);
    let confirm = move || {
        if pending.get_untracked().is_some() {
            pending.set(None);
            on_confirm.run(());
        }
    };
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if pending.with_untracked(Option::is_none) {
            return;
        }
        match ev.key().as_str() {
            "Escape" => {
                ev.prevent_default();
                ev.stop_propagation();
                cancel();
            }
            "Enter" => {
                ev.prevent_default();
                confirm();
            }
            _ => {}
        }
    });
    on_cleanup(move || keys.remove());
    let confirm_ref = NodeRef::<leptos::html::Button>::new();
    Effect::new(move |_| {
        if let Some(button) = confirm_ref.get() {
            let _ = button.focus();
        }
    });
    move || {
        pending.get().map(|c| {
            let label = c.title.clone();
            view! {
                <div class="modal-backdrop" data-testid="confirm-backdrop" on:click=move |_| cancel()>
                    <div
                        class="modal confirm-dialog"
                        role="alertdialog"
                        aria-modal="true"
                        aria-label=label
                        data-testid="confirm-dialog"
                        on:click=|ev| ev.stop_propagation()
                    >
                        <h3>{c.title}</h3>
                        <p data-testid="confirm-message">{c.message}</p>
                        <div class="modal-actions">
                            <button type="button" data-testid="confirm-cancel" on:click=move |_| cancel()>
                                {move || tr("Annuler")}
                            </button>
                            <button
                                type="button"
                                class="danger"
                                data-testid="confirm-ok"
                                node_ref=confirm_ref
                                on:click=move |_| confirm()
                            >
                                {c.confirm}
                            </button>
                        </div>
                    </div>
                </div>
            }
        })
    }
}
