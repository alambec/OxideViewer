//! Whether the viewer is loading or computing something — series frames, a segmentation, an
//! MPR volume or oblique image, a slab, the 3D — for the moving logo of the bottom-right
//! corner (`components::activity_indicator`).
//!
//! Anything that works for a while holds an [`ActivityToken`] ([`begin`]) until it is done, or
//! hands a condition to [`watch`], which holds one while the condition is true and gives it
//! back when the component that called it is cleaned up. The counts live in a thread-local
//! registry, not in a context, so that a store or an async task can take a token without
//! reaching the workspace; the signal the indicator reads is written after the change, never
//! while a view renders or an owner is cleaned up.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};

use leptos::prelude::*;

/// What the viewer is busy with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    /// Metadata, frames or a segmentation coming from the server.
    Loading,
    /// A volume, an image or a projection being computed here (MPR, slab, 3D).
    Computing,
}

/// How many tokens of each activity are held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub loading: usize,
    pub computing: usize,
}

impl Counts {
    fn change(&mut self, activity: Activity, held: bool) {
        let count = match activity {
            Activity::Loading => &mut self.loading,
            Activity::Computing => &mut self.computing,
        };
        *count = if held {
            *count + 1
        } else {
            count.saturating_sub(1)
        };
    }

    pub fn is_busy(&self) -> bool {
        self.loading > 0 || self.computing > 0
    }

    /// What the indicator says (a French source string for `i18n::tr`), `None` when idle.
    pub fn label(&self) -> Option<&'static str> {
        match (self.loading > 0, self.computing > 0) {
            (true, true) => Some("Chargement et calcul en cours…"),
            (true, false) => Some("Chargement en cours…"),
            (false, true) => Some("Calcul en cours…"),
            (false, false) => None,
        }
    }
}

thread_local! {
    static COUNTS: Cell<Counts> = Cell::new(Counts::default());
    static SIGNAL: RefCell<Option<ArcRwSignal<Counts>>> = const { RefCell::new(None) };
    static FLUSH_PENDING: Cell<bool> = const { Cell::new(false) };
}

fn signal() -> ArcRwSignal<Counts> {
    SIGNAL.with_borrow_mut(|s| {
        s.get_or_insert_with(|| ArcRwSignal::new(COUNTS.get()))
            .clone()
    })
}

/// Copies the counts into the signal, once per task however many changes it saw.
fn schedule_flush() {
    if FLUSH_PENDING.replace(true) {
        return;
    }
    let flush = || {
        FLUSH_PENDING.set(false);
        let counts = COUNTS.get();
        let signal = signal();
        if signal.get_untracked() != counts {
            signal.set(counts);
        }
    };
    #[cfg(target_arch = "wasm32")]
    leptos::task::spawn_local(async move { flush() });
    #[cfg(not(target_arch = "wasm32"))]
    flush();
}

fn change(activity: Activity, held: bool) {
    COUNTS.with(|c| {
        let mut counts = c.get();
        counts.change(activity, held);
        c.set(counts);
    });
    schedule_flush();
}

/// Held while something works; dropping it says the work is over.
#[derive(Debug)]
#[must_use = "the activity ends when the token is dropped"]
pub struct ActivityToken(Activity);

impl Drop for ActivityToken {
    fn drop(&mut self) {
        change(self.0, false);
    }
}

/// Starts `activity`, until the token is dropped.
pub fn begin(activity: Activity) -> ActivityToken {
    change(activity, true);
    ActivityToken(activity)
}

/// The counts (tracked).
pub fn counts() -> Counts {
    signal().get()
}

/// The counts now, untracked (what the indicator checks once its delay is over).
pub fn counts_now() -> Counts {
    COUNTS.get()
}

/// Holds `activity` while `busy()` is true (an effect tracking it), until the calling
/// component is cleaned up.
pub fn watch(activity: Activity, busy: impl Fn() -> bool + 'static) {
    let held: Arc<Mutex<Option<ActivityToken>>> = Arc::default();
    {
        let held = held.clone();
        Effect::new(move |_| {
            let busy = busy();
            let Ok(mut slot) = held.lock() else {
                return;
            };
            match (busy, slot.is_some()) {
                (true, false) => *slot = Some(begin(activity)),
                (false, true) => *slot = None,
                _ => {}
            }
        });
    }
    on_cleanup(move || {
        if let Ok(mut slot) = held.lock() {
            slot.take();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_count_until_dropped() {
        let before = counts_now();
        let a = begin(Activity::Loading);
        let b = begin(Activity::Computing);
        let c = begin(Activity::Computing);
        let now = counts_now();
        assert_eq!(now.loading, before.loading + 1);
        assert_eq!(now.computing, before.computing + 2);
        drop(b);
        assert_eq!(counts_now().computing, before.computing + 1);
        drop((a, c));
        assert_eq!(counts_now(), before);
        assert_eq!(signal().get_untracked(), before);
    }

    #[test]
    fn labels_say_what_runs() {
        let mut counts = Counts::default();
        assert_eq!(counts.label(), None);
        assert!(!counts.is_busy());
        counts.change(Activity::Loading, true);
        assert_eq!(counts.label(), Some("Chargement en cours…"));
        counts.change(Activity::Computing, true);
        assert_eq!(counts.label(), Some("Chargement et calcul en cours…"));
        counts.change(Activity::Loading, false);
        assert_eq!(counts.label(), Some("Calcul en cours…"));
        counts.change(Activity::Computing, false);
        counts.change(Activity::Computing, false);
        assert_eq!(counts, Counts::default());
    }
}
