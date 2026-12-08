//! The moving logo of the bottom-right corner, shown while the viewer loads or computes
//! (`crate::activity`): its gantry turns and its slice goes through it, as on the boot screen.
//! It comes after `SHOW_DELAY_MS` of work, so that a quick step does not make it blink, and
//! goes as soon as everything is done.

use std::time::Duration;

use leptos::prelude::*;

use crate::activity::{self, Counts};
use crate::i18n::tr;

/// Work shorter than this shows nothing.
const SHOW_DELAY_MS: u64 = 300;

#[component]
pub fn ActivityIndicator() -> impl IntoView {
    let counts = Memo::new(move |_| activity::counts());
    let busy = Memo::new(move |_| counts.get().is_busy());
    let shown = RwSignal::new(false);
    // Counts the busy spells, so that a delay started by an earlier one does nothing.
    let spell = StoredValue::new(0u64);
    Effect::new(move |_| {
        if busy.get() {
            let this = spell.get_value() + 1;
            spell.set_value(this);
            set_timeout(
                move || {
                    if spell.try_get_value() == Some(this) && activity::counts_now().is_busy() {
                        shown.try_set(true);
                    }
                },
                Duration::from_millis(SHOW_DELAY_MS),
            );
        } else {
            spell.update_value(|s| *s += 1);
            shown.set(false);
        }
    });
    // The last label stays while the logo fades out.
    let label = Memo::new(move |previous: Option<&&'static str>| {
        counts
            .get()
            .label()
            .or(previous.copied())
            .unwrap_or("Chargement en cours…")
    });
    let kind = move || {
        let Counts { loading, computing } = counts.get();
        match (loading > 0, computing > 0) {
            (true, true) => "both",
            (true, false) => "loading",
            (false, true) => "computing",
            (false, false) => "idle",
        }
    };
    view! {
        <div
            class="activity-indicator"
            class:shown=move || shown.get()
            role="status"
            aria-live="polite"
            aria-hidden=move || (!shown.get()).to_string()
            data-testid="activity-indicator"
            data-activity=kind
            data-shown=move || shown.get().to_string()
            title=move || tr(label.get())
        >
            <svg class="activity-logo" viewBox="0 0 64 64" aria-hidden="true">
                <defs>
                    <mask id="activity-crosshair">
                        <rect width="64" height="64" fill="#fff" />
                        <path
                            d="M17.5 24.3L27.6 28.3M36.4 31.7L46.5 35.7M46.5 24.3L36.4 28.3M27.6 31.7L17.5 35.7"
                            stroke="#000"
                            stroke-width="2.4"
                        />
                    </mask>
                </defs>
                <g
                    class="activity-gantry"
                    fill="none"
                    stroke="#e1e1e1"
                    stroke-width="3.2"
                    stroke-linecap="round"
                >
                    <path d="M9.1 22A25 25 0 0 1 54.9 22" />
                    <path d="M12 47A25 25 0 0 0 52 47" />
                </g>
                <path class="activity-next" d="M4 38L8 38L32 47L56 38L60 38L32 50.6Z" fill="#e1e1e1" />
                <g class="activity-slice">
                    <path d="M4 30L32 19L60 30L32 41Z" fill="#d4622a" mask="url(#activity-crosshair)" />
                </g>
            </svg>
            <span class="activity-label">{move || tr(label.get())}</span>
        </div>
    }
}
