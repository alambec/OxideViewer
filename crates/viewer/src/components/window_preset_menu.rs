//! Items of the « Fenêtres CT » menu of the toolbar: one button per window preset of a CT
//! (`window_presets::CT_WINDOW_PRESETS`), pressed while the active cell shows its window.

use leptos::prelude::*;

use crate::components::icons::{ToolIcon, tool_icon};
use crate::components::viewport::ViewState;
use crate::i18n::tr;
use crate::keymap::{KeyAction, hinted};
use crate::preferences::{DefaultWindow, UserPreferences};
use crate::window_presets::{CT_WINDOW_PRESETS, CtWindowPreset, apply, preset_of};

/// `W 1500 · L -600`: a preset's window as the menu writes it.
fn window_text(width: f64, center: f64) -> String {
    format!("W {width} · L {center}")
}

/// « Poumon (2) »: a preset's name and the key that chooses it (BF-28: the key in force).
fn preset_title(preset: &CtWindowPreset) -> String {
    let n = CT_WINDOW_PRESETS
        .iter()
        .position(|p| p.id == preset.id)
        .map_or(0, |i| i as u8 + 1);
    hinted(preset.label, KeyAction::WindowPreset(n))
}

/// The preset buttons, acting on `target` (the state of the active cell); `on_chosen` runs
/// once a preset is applied (the menu closes).
#[component]
pub fn WindowPresetItems(
    target: Signal<RwSignal<ViewState>>,
    on_chosen: Callback<()>,
) -> impl IntoView {
    let shown = Signal::derive(move || target.get().with(|s| preset_of(s.voi).map(|p| p.id)));
    let preferences = use_context::<UserPreferences>();
    // The preset CTs open with (BF-28), if one is.
    let opening = Signal::derive(move || {
        preferences.and_then(|p| {
            p.resolved
                .with(|r| preset_of(r.window_for(Some("CT"))).map(|preset| preset.id))
        })
    });
    view! {
        <div class="wl-presets" role="group" aria-label=move || tr("Fenêtres CT")>
            {CT_WINDOW_PRESETS
                .iter()
                .map(|preset| {
                    let on = move || shown.get() == Some(preset.id);
                    let is_opening = move || opening.get() == Some(preset.id);
                    let star_title = move || {
                        tr(if is_opening() {
                            "Ne plus ouvrir les CT dans cette fenêtre"
                        } else {
                            "Ouvrir les CT dans cette fenêtre"
                        })
                    };
                    view! {
                        <div class="wl-preset-row">
                        <button
                            type="button"
                            class="tool menu-item wl-preset"
                            data-testid=format!("wl-preset-{}", preset.id)
                            class:active=on
                            aria-pressed=move || on().to_string()
                            title=move || preset_title(preset)
                            on:click=move |_| {
                                target.get_untracked().update(|s| apply(s, preset));
                                on_chosen.run(());
                            }
                        >
                            <span class="wl-preset-name">{move || tr(preset.label)}</span>
                            <small class="wl-preset-window">{window_text(preset.width, preset.center)}</small>
                        </button>
                        <button
                            type="button"
                            class="icon wl-preset-default"
                            data-testid=format!("wl-preset-default-{}", preset.id)
                            class:active=is_opening
                            aria-pressed=move || is_opening().to_string()
                            title=star_title
                            aria-label=star_title
                            on:click=move |_| {
                                let Some(p) = preferences else { return };
                                let unset = is_opening();
                                let site_has_one = p.site().windows.contains_key("CT");
                                p.update(|prefs| {
                                    if !unset {
                                        prefs.windows.insert(
                                            "CT".into(),
                                            Some(DefaultWindow { center: preset.center, width: preset.width }),
                                        );
                                    } else if site_has_one {
                                        // The file's window, against the site's.
                                        prefs.windows.insert("CT".into(), None);
                                    } else {
                                        prefs.windows.remove("CT");
                                    }
                                });
                            }
                        >
                            {move || if is_opening() { tool_icon(ToolIcon::StarFilled).into_any() } else { tool_icon(ToolIcon::Star).into_any() }}
                        </button>
                        </div>
                    }
                })
                .collect_view()}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_written_as_integers() {
        assert_eq!(window_text(1500.0, -600.0), "W 1500 · L -600");
        assert_eq!(window_text(80.0, 40.0), "W 80 · L 40");
    }
}
