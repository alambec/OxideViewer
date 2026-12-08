//! Colour scale of a PET shown in a viewport: the colour table from the
//! lower to the upper bound of its window, in the unit shown.

use leptos::prelude::*;
use oxideviewer_core::colormap::Colormap;

use crate::fusion::{scale_attr, scale_label};

/// Vertical bar on the right of a viewport, with its bounds and unit;
/// `status` (loading, failure, no PET on the slice) is shown above it.
#[component]
pub fn ColorScale(
    colormap: Signal<Colormap>,
    /// Lower and upper bounds, in the unit shown.
    window: Signal<Option<(f64, f64)>>,
    unit: Signal<String>,
    status: Signal<Option<String>>,
    /// Extra class of the scale (`dose-scale`, `lower`).
    #[prop(optional, into)]
    class: Signal<String>,
    /// `data-testid` of the status line.
    #[prop(optional)]
    status_testid: Option<&'static str>,
) -> impl IntoView {
    let status_testid = status_testid.unwrap_or("color-scale-status");
    let bound = move |pick: fn((f64, f64)) -> f64| {
        move || {
            window
                .get()
                .map(|w| scale_label(pick(w)))
                .unwrap_or_default()
        }
    };
    view! {
        <div
            class=move || format!("color-scale {}", class.get())
            data-testid="color-scale"
            data-colormap=move || colormap.get().key()
            data-lower=move || window.get().map(|w| scale_attr(w.0)).unwrap_or_default()
            data-upper=move || window.get().map(|w| scale_attr(w.1)).unwrap_or_default()
            data-unit=move || unit.get()
        >
            {move || status.get().map(|text| view! {
                <div class="color-scale-status" data-testid=status_testid>{text}</div>
            })}
            <div class="color-scale-body">
                <div class="color-scale-labels">
                    <span>{bound(|w| w.1)}</span>
                    <span>{bound(|w| (w.0 + w.1) / 2.0)}</span>
                    <span>{bound(|w| w.0)}</span>
                </div>
                <div
                    class="color-scale-bar"
                    style=move || format!("background: {}", colormap.get().css_gradient(16))
                ></div>
            </div>
            <div class="color-scale-unit">{move || unit.get()}</div>
        </div>
    }
}
