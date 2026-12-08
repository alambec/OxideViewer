//! Legend of the isodose lines of a viewport: one row per visible level
//! (colour, « 95 % · 57.00 Gy »), then the reference dose and its source.

use leptos::prelude::*;

use crate::dose::format_percent;

/// One row of the legend.
#[derive(Debug, Clone, PartialEq)]
pub struct LegendRow {
    /// The level, signed for a dose error.
    pub percent: f64,
    /// Colour of its line (`dose::line_color`).
    pub color: [u8; 3],
    pub label: String,
}

#[component]
pub fn IsodoseLegend(
    rows: Signal<Vec<LegendRow>>,
    /// « Réf. 60.00 Gy » and where it comes from.
    reference: Signal<Option<(String, String)>>,
    /// Loading, failure, no dose on the slice, hidden.
    status: Signal<Option<String>>,
    /// Extra class (placement under a PET colour scale).
    #[prop(optional, into)]
    class: Signal<String>,
) -> impl IntoView {
    view! {
        <div class=move || format!("isodose-legend {}", class.get()) data-testid="isodose-legend">
            {move || status.get().map(|text| view! {
                <div class="color-scale-status" data-testid="dose-scale-status">{text}</div>
            })}
            <ul>
                <For each=move || rows.get() key=|r| r.label.clone() let:row>
                    {
                        let [r, g, b] = row.color;
                        view! {
                            <li data-testid="isodose-legend-row" data-level=format_percent(row.percent)>
                                <span class="isodose-swatch" style=format!("background: rgb({r}, {g}, {b})")></span>
                                <span>{row.label.clone()}</span>
                            </li>
                        }
                    }
                </For>
            </ul>
            {move || reference.get().map(|(value, source)| {
                let title = source.clone();
                view! {
                    <div class="isodose-reference" data-testid="isodose-reference" title=title>
                        <span>{value}</span>
                        <span class="isodose-source">{source}</span>
                    </div>
                }
            })}
        </div>
    }
}
