//! Shared behaviour of the two side panels of the viewer (series on the
//! left, tools on the right): folding to a strip, remembered in this
//! browser, and a width set by dragging the edge facing the viewports
//! (`PanelResizer`), remembered too.

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{KeyboardEvent, PointerEvent};

use crate::i18n::tr;

/// Width limits of a side panel, in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelWidth {
    pub default: f64,
    pub min: f64,
    pub max: f64,
}

impl PanelWidth {
    /// `width` brought within the limits; the default when not finite.
    pub fn clamp(self, width: f64) -> f64 {
        if width.is_finite() {
            width.clamp(self.min, self.max).round()
        } else {
            self.default
        }
    }

    /// These limits, the maximum lowered to `cap` (never below the minimum).
    pub fn capped(self, cap: f64) -> Self {
        Self {
            max: self.max.min(cap.max(self.min)),
            ..self
        }
    }

    /// Width from the value stored in this browser: the default when absent
    /// or unreadable, else clamped.
    pub fn from_stored(self, value: Option<&str>) -> f64 {
        value
            .and_then(|v| v.trim().parse::<f64>().ok())
            .map_or(self.default, |w| self.clamp(w))
    }
}

/// Side of the viewer a panel lies on; its handle is on the opposite edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelSide {
    Left,
    Right,
}

impl PanelSide {
    /// Width of the panel after the pointer moved by `dx` CSS pixels from
    /// where a drag started on a panel `start` wide.
    pub fn dragged_width(self, limits: PanelWidth, start: f64, dx: f64) -> f64 {
        limits.clamp(match self {
            PanelSide::Left => start + dx,
            PanelSide::Right => start - dx,
        })
    }
}

/// Largest share of the window a panel may take (`max-width` of its CSS too).
const MAX_SHARE: f64 = 0.4;

/// The limits, the maximum lowered to the share of the window a panel may
/// take.
fn window_limits(limits: PanelWidth) -> PanelWidth {
    #[cfg(target_arch = "wasm32")]
    {
        match window().inner_width().ok().and_then(|w| w.as_f64()) {
            Some(w) => limits.capped((w * MAX_SHARE).floor()),
            None => limits,
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = MAX_SHARE;
        limits
    }
}

/// Step of the arrow keys on a focused handle, in CSS pixels.
const KEY_STEP: f64 = 16.0;

/// Value stored under `key` in this browser's `localStorage`.
fn stored(key: &str) -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(key).ok().flatten())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = key;
        None
    }
}

/// Stores `value` under `key` in this browser (`None` removes it).
#[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))]
fn store(key: &str, value: Option<&str>) {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(storage) = window().local_storage().ok().flatten() {
            let _ = match value {
                Some(v) => storage.set_item(key, v),
                None => storage.remove_item(key),
            };
        }
    }
}

/// Whether a panel was left folded in this browser.
pub fn stored_collapsed(key: &str) -> bool {
    stored(key).is_some_and(|v| v == "1")
}

/// Remembers in this browser whether a panel is folded.
pub fn store_collapsed(key: &str, collapsed: bool) {
    store(key, collapsed.then_some("1"));
}

/// Width of a panel remembered in this browser, else its default.
pub fn stored_width(key: &str, limits: PanelWidth) -> f64 {
    limits.from_stored(stored(key).as_deref())
}

/// Remembers in this browser the width of a panel (the default is not kept).
fn store_width(key: &str, limits: PanelWidth, width: f64) {
    let text = width.to_string();
    store(key, (width != limits.default).then_some(text.as_str()));
}

/// Inline width of an unfolded panel; a folded one takes the strip width
/// of its CSS.
pub fn width_style(width: RwSignal<f64>, collapsed: Signal<bool>) -> impl Fn() -> String {
    move || {
        if collapsed.get() {
            String::new()
        } else {
            format!("width: {}px", width.get())
        }
    }
}

/// Handle on the edge of a side panel facing the viewports: dragged, it
/// widens or narrows the panel; double-clicked, the default width comes
/// back; focused, the arrow keys move it. Hidden while the panel is folded.
/// The width is remembered under `storage_key` when a change ends.
#[component]
pub fn PanelResizer(
    width: RwSignal<f64>,
    side: PanelSide,
    limits: PanelWidth,
    storage_key: &'static str,
    collapsed: Signal<bool>,
    #[prop(into)] testid: String,
) -> impl IntoView {
    // Pointer x and panel width when the drag started.
    let drag = StoredValue::new(None::<(f64, f64)>);
    let dragging = RwSignal::new(false);
    let on_pointerdown = move |ev: PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        ev.prevent_default();
        if let Some(handle) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        {
            let _ = handle.set_pointer_capture(ev.pointer_id());
        }
        // The shown width: the stored one may exceed a narrower window.
        let start = window_limits(limits).clamp(width.get_untracked());
        drag.set_value(Some((f64::from(ev.client_x()), start)));
        dragging.set(true);
    };
    let on_pointermove = move |ev: PointerEvent| {
        if let Some((x0, w0)) = drag.get_value() {
            let w = side.dragged_width(window_limits(limits), w0, f64::from(ev.client_x()) - x0);
            if w != width.get_untracked() {
                width.set(w);
            }
        }
    };
    let end = move |_: PointerEvent| {
        if drag.get_value().is_some() {
            drag.set_value(None);
            dragging.set(false);
            store_width(storage_key, limits, width.get_untracked());
        }
    };
    let on_keydown = move |ev: KeyboardEvent| {
        // The handle follows the arrow, as when dragged.
        let dx = match ev.key().as_str() {
            "ArrowLeft" => -KEY_STEP,
            "ArrowRight" => KEY_STEP,
            _ => return,
        };
        ev.prevent_default();
        ev.stop_propagation();
        let limits = window_limits(limits);
        let w = side.dragged_width(limits, limits.clamp(width.get_untracked()), dx);
        width.set(w);
        store_width(storage_key, limits, w);
    };
    let label =
        move || tr("Glisser pour changer la largeur du panneau (double-clic : largeur par défaut)");
    view! {
        <div
            class="panel-resizer"
            class:left=side == PanelSide::Left
            class:right=side == PanelSide::Right
            class:dragging=move || dragging.get()
            hidden=move || collapsed.get()
            data-testid=testid
            role="separator"
            aria-orientation="vertical"
            aria-valuenow=move || width.get().to_string()
            aria-valuemin=limits.min.to_string()
            aria-valuemax=limits.max.to_string()
            tabindex="0"
            title=label
            aria-label=label
            on:pointerdown=on_pointerdown
            on:pointermove=on_pointermove
            on:pointerup=end
            on:pointercancel=end
            on:dblclick=move |_| {
                width.set(limits.default);
                store_width(storage_key, limits, limits.default);
            }
            on:keydown=on_keydown
        ></div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: PanelWidth = PanelWidth {
        default: 220.0,
        min: 160.0,
        max: 600.0,
    };

    #[test]
    fn a_stored_width_is_read_within_the_limits() {
        assert_eq!(LIMITS.from_stored(None), 220.0);
        assert_eq!(LIMITS.from_stored(Some("300")), 300.0);
        assert_eq!(LIMITS.from_stored(Some(" 300.4 ")), 300.0);
        assert_eq!(LIMITS.from_stored(Some("20")), 160.0);
        assert_eq!(LIMITS.from_stored(Some("5000")), 600.0);
        assert_eq!(LIMITS.from_stored(Some("large")), 220.0);
        assert_eq!(LIMITS.from_stored(Some("NaN")), 220.0);
        assert_eq!(LIMITS.from_stored(Some("inf")), 220.0);
    }

    #[test]
    fn dragging_towards_the_viewports_widens_a_panel() {
        // The left panel's handle is on its right edge.
        assert_eq!(PanelSide::Left.dragged_width(LIMITS, 220.0, 50.0), 270.0);
        assert_eq!(PanelSide::Left.dragged_width(LIMITS, 220.0, -30.0), 190.0);
        // The right panel's handle is on its left edge.
        assert_eq!(PanelSide::Right.dragged_width(LIMITS, 280.0, -50.0), 330.0);
        assert_eq!(PanelSide::Right.dragged_width(LIMITS, 280.0, 40.0), 240.0);
        // Never beyond the limits.
        assert_eq!(PanelSide::Left.dragged_width(LIMITS, 220.0, -500.0), 160.0);
        assert_eq!(PanelSide::Right.dragged_width(LIMITS, 280.0, -900.0), 600.0);
    }

    #[test]
    fn a_narrow_window_lowers_the_maximum_but_never_below_the_minimum() {
        assert_eq!(LIMITS.capped(400.0).max, 400.0);
        assert_eq!(LIMITS.capped(4000.0).max, 600.0);
        assert_eq!(LIMITS.capped(100.0).max, 160.0);
        assert_eq!(
            PanelSide::Left.dragged_width(LIMITS.capped(400.0), 220.0, 500.0),
            400.0
        );
    }
}
