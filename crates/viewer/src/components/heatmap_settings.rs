//! Window of a heatmap — a fractional segmentation whose segments hold
//! several values (probability, occupancy) — shown under its segments in the
//! « Segmentation » tab: colour table, lower and upper bounds, presets, as
//! for a PET or a dose.

use leptos::prelude::*;
use oxideviewer_core::colormap::Colormap;

use crate::components::pet_menu::colormap_name;
use crate::i18n::tr;
use crate::segmentation::{FRACTION_PRESETS, FractionDisplay, SegmentationState};

/// A fraction (0..=1) in whole percent.
pub fn percent(f: f32) -> u8 {
    (f * 100.0).round().clamp(0.0, 100.0) as u8
}

/// CSS gradient of the scale under the bounds, from 0 % (left) to 100 %
/// (right): nothing under the lower bound; then the colour table spread over
/// the window, or the segment's colour `segment` whose opacity follows the
/// fraction up to the upper bound; the top colour above it.
pub fn scale_gradient(display: &FractionDisplay, segment: [u8; 3]) -> String {
    const STEPS: usize = 8;
    let (lower, upper) = (f64::from(display.lower), f64::from(display.upper));
    let pct = |f: f64| format!("{:.1}%", f * 100.0);
    let mut stops = vec![
        "transparent 0%".to_owned(),
        format!("transparent {}", pct(lower)),
    ];
    for i in 0..=STEPS {
        let f = lower + (upper - lower) * i as f64 / STEPS as f64;
        let colour = match display.colormap {
            Some(c) => {
                let [r, g, b] = c.rgb(i as f64 / STEPS as f64);
                format!("rgb({r}, {g}, {b})")
            }
            None => {
                let [r, g, b] = segment;
                let alpha = (f / upper.max(1e-6)).min(1.0);
                format!("rgba({r}, {g}, {b}, {alpha:.2})")
            }
        };
        stops.push(format!("{colour} {}", pct(f)));
    }
    if let Some(last) = stops.last().cloned()
        && let Some((colour, _)) = last.rsplit_once(' ')
    {
        stops.push(format!("{colour} 100%"));
    }
    format!("linear-gradient(to right, {})", stops.join(", "))
}

/// Settings of the heatmap `seg`.
#[component]
pub fn HeatmapSettings(seg: SegmentationState) -> impl IntoView {
    let display = seg.fraction_display();
    let segments = seg.segments();
    // Colour of the scale without colour table: the first visible segment.
    let colour = Memo::new(move |_| {
        segments.with(|list| {
            list.iter()
                .find(|s| s.visible)
                .or(list.first())
                .map_or([255, 255, 255], |s| s.color)
        })
    });
    let colormap = Memo::new(move |_| display.with(|d| d.colormap));
    let lower = Memo::new(move |_| display.with(|d| percent(d.lower)));
    let upper = Memo::new(move |_| display.with(|d| percent(d.upper)));
    let set_window = move |lower: u8, upper: u8| {
        display.update(|d| *d = d.with_window(f32::from(lower) / 100.0, f32::from(upper) / 100.0));
    };
    let range = move |testid: &'static str, label: &'static str, is_lower: bool| {
        let value = if is_lower { lower } else { upper };
        view! {
            <label class="heatmap-row">
                <span>{move || tr(label)}</span>
                <input
                    type="range"
                    min="0"
                    max="100"
                    step="1"
                    data-testid=testid
                    aria-label=move || tr(label)
                    prop:value=move || value.get().to_string()
                    on:input=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<u8>() {
                            let v = v.min(100);
                            if is_lower {
                                set_window(v, upper.get_untracked().max(v.saturating_add(1)).min(100));
                            } else {
                                set_window(lower.get_untracked().min(v.saturating_sub(1)), v.max(1));
                            }
                        }
                    }
                />
                <output data-testid=format!("{testid}-value")>{move || format!("{} %", value.get())}</output>
            </label>
        }
    };
    view! {
        <div
            class="heatmap-settings"
            data-testid="heatmap-settings"
            // Settings of this map only: the click does not select the layer.
            on:click=|ev| ev.stop_propagation()
        >
            <div class="heatmap-title">
                <span>{move || tr("Carte de valeurs")}</span>
            </div>
            <label class="heatmap-row">
                <span>{move || tr("Couleurs")}</span>
                <select
                    data-testid="heatmap-colormap"
                    on:change=move |ev| {
                        let key = event_target_value(&ev);
                        let colormap = Colormap::from_key(&key);
                        display.update(|d| d.colormap = colormap);
                    }
                >
                    <option value="segment" prop:selected=move || colormap.get().is_none()>
                        {move || tr("Couleur du segment")}
                    </option>
                    {Colormap::ALL
                        .into_iter()
                        .map(|c| view! {
                            <option value=c.key() prop:selected=move || colormap.get() == Some(c)>
                                {colormap_name(c)}
                            </option>
                        })
                        .collect_view()}
                </select>
            </label>
            {range("heatmap-lower", "Min", true)}
            {range("heatmap-upper", "Max", false)}
            <div
                class="heatmap-scale"
                data-testid="heatmap-scale"
                style:background=move || display.with(|d| scale_gradient(d, colour.get()))
            ></div>
            <div class="heatmap-scale-labels" aria-hidden="true">
                <span>"0 %"</span>
                <span>"50 %"</span>
                <span>"100 %"</span>
            </div>
            <div class="heatmap-presets">
                {FRACTION_PRESETS
                    .into_iter()
                    .map(|(lo, hi)| view! {
                        <button
                            type="button"
                            class="pet-preset"
                            class:active=move || lower.get() == lo && upper.get() == hi
                            data-testid="heatmap-preset"
                            data-lower=lo.to_string()
                            data-upper=hi.to_string()
                            on:click=move |_| set_window(lo, hi)
                        >
                            {format!("{lo}–{hi} %")}
                        </button>
                    })
                    .collect_view()}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percents_are_whole_and_bounded() {
        assert_eq!(percent(0.5), 50);
        assert_eq!(percent(0.996), 100);
        assert_eq!(percent(1.5), 100);
        assert_eq!(percent(-0.2), 0);
    }

    #[test]
    fn the_scale_is_empty_under_the_window() {
        let d = FractionDisplay::default();
        let g = scale_gradient(&d, [255, 0, 0]);
        assert!(g.starts_with("linear-gradient(to right, transparent 0%, transparent 50.0%, rgba(255, 0, 0, 0.50) 50.0%"));
        assert!(g.ends_with("rgba(255, 0, 0, 1.00) 100.0%, rgba(255, 0, 0, 1.00) 100%)"));
        let hot = FractionDisplay {
            colormap: Some(Colormap::HotIron),
            ..d.with_window(0.2, 0.6)
        };
        let g = scale_gradient(&hot, [255, 0, 0]);
        let [r, g0, b] = Colormap::HotIron.rgb(0.0);
        assert!(g.contains(&format!("rgb({r}, {g0}, {b}) 20.0%")));
        let [r, g1, b] = Colormap::HotIron.rgb(1.0);
        assert!(g.contains(&format!("rgb({r}, {g1}, {b}) 60.0%")));
        assert!(g.ends_with(&format!("rgb({r}, {g1}, {b}) 100%)")));
    }
}
