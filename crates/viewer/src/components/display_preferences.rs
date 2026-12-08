//! The « Affichage » tab of the settings (BF-28, EF-28.1): the opening window per modality,
//! the opening tool, the synchronisations, the look of new segmentations and the 3D presets.
//! Each control shows the value in force and « (site) » when it comes from `config.json`;
//! a change is the user's at once (`UserPreferences::update`).

use leptos::prelude::*;
use oxideviewer_core::vrt::Modality3d;

use crate::components::viewport::Tool;
use crate::i18n::tr;
use crate::preferences::{
    DefaultWindow, OFFERED_WINDOW_MODALITIES, Preferences, SyncPrefs, UserPreferences,
};
use crate::window_presets::{CT_WINDOW_PRESETS, preset_of};

/// « (site) » beside a value that comes from the site's defaults.
fn site_mark(shown: impl Fn() -> bool + Send + Sync + 'static) -> impl IntoView {
    move || {
        shown().then(|| {
            view! { <span class="pref-site" title=move || tr("Valeur par défaut du site")>{move || tr("(site)")}</span> }
        })
    }
}

/// The choice of a window select: the file's, a CT preset or the user's own.
fn window_choice(modality: &str, window: Option<DefaultWindow>) -> String {
    match window {
        None => "file".into(),
        Some(w) if modality == "CT" => {
            preset_of(Some(w.window())).map_or_else(|| "custom".into(), |p| p.id.to_owned())
        }
        Some(_) => "custom".into(),
    }
}

/// One modality's row: its choice, and width and level when it is the user's own.
fn window_row(prefs: UserPreferences, modality: String) -> impl IntoView {
    let m = StoredValue::new(modality.clone());
    let shown = Memo::new(move |_| {
        prefs
            .resolved
            .with(|r| m.with_value(|m| r.windows.get(m).copied()))
    });
    let from_site = move || {
        let m = m.get_value();
        prefs.with_mine(|p| !p.windows.contains_key(&m))
            && prefs.with_site(|p| p.windows.contains_key(&m))
    };
    let set = move |window: Option<DefaultWindow>| {
        let m = m.get_value();
        let site_has = prefs.site().windows.contains_key(&m);
        prefs.update(|p| {
            match window {
                Some(w) => p.windows.insert(m.clone(), Some(w)),
                // The file's window: against a window of the site, said explicitly.
                None if site_has => p.windows.insert(m.clone(), None),
                None => p.windows.remove(&m),
            };
        });
    };
    // « Personnalisée » chosen: kept while its values happen to be a preset's.
    let custom = RwSignal::new(false);
    let choice = move || {
        if custom.get() && shown.with(Option::is_some) {
            "custom".to_owned()
        } else {
            window_choice(&m.get_value(), shown.get())
        }
    };
    let on_choice = move |ev: leptos::ev::Event| {
        let value = event_target_value(&ev);
        custom.set(value == "custom");
        match value.as_str() {
            "file" => set(None),
            "custom" => set(Some(shown.get_untracked().unwrap_or(DefaultWindow {
                center: 40.0,
                width: 400.0,
            }))),
            id => {
                if let Some(p) = CT_WINDOW_PRESETS.iter().find(|p| p.id == id) {
                    set(Some(DefaultWindow {
                        center: p.center,
                        width: p.width,
                    }));
                }
            }
        }
    };
    let number = move |is_width: bool| {
        move |ev: leptos::ev::Event| {
            let Ok(v) = event_target_value(&ev)
                .trim()
                .replace(',', ".")
                .parse::<f64>()
            else {
                return;
            };
            let Some(mut w) = shown.get_untracked() else {
                return;
            };
            if is_width {
                if !(v.is_finite() && v > 0.0) {
                    return;
                }
                w.width = v;
            } else {
                if !v.is_finite() {
                    return;
                }
                w.center = v;
            }
            set(Some(w));
        }
    };
    let is_ct = modality == "CT";
    let testid = format!("pref-window-{modality}");
    view! {
        <div class="pref-row pref-window" data-testid=format!("pref-window-row-{modality}")>
            <span class="pref-modality">{modality.clone()}</span>
            <select data-testid=testid.clone() prop:value=choice on:change=on_choice>
                <option value="file" prop:selected=move || choice() == "file">{move || tr("Celle du fichier")}</option>
                {is_ct.then(|| CT_WINDOW_PRESETS.iter().map(|p| view! {
                    <option value=p.id prop:selected=move || choice() == p.id>{move || tr(p.label)}</option>
                }).collect_view())}
                <option value="custom" prop:selected=move || choice() == "custom">{move || tr("Personnalisée")}</option>
            </select>
            {move || (choice() == "custom").then(|| view! {
                <label class="pref-number">
                    "W"
                    <input
                        type="number"
                        min="1"
                        data-testid=format!("{testid}-width")
                        prop:value=move || shown.get().map(|w| w.width.to_string()).unwrap_or_default()
                        on:change=number(true)
                    />
                </label>
                <label class="pref-number">
                    "L"
                    <input
                        type="number"
                        data-testid=format!("{testid}-center")
                        prop:value=move || shown.get().map(|w| w.center.to_string()).unwrap_or_default()
                        on:change=number(false)
                    />
                </label>
            })}
            {site_mark(from_site)}
        </div>
    }
}

/// The « Affichage » tab of `prefs` (open on a user).
#[component]
pub fn DisplayPreferences(prefs: UserPreferences) -> impl IntoView {
    // Modalities given a row though still at the file's window.
    let added = RwSignal::new(Vec::<String>::new());
    let modalities = Memo::new(move |_| {
        let mut list: Vec<String> = prefs.resolved.with(|r| r.windows.keys().cloned().collect());
        prefs.with_mine(|p| list.extend(p.windows.keys().cloned()));
        added.with(|a| list.extend(a.iter().cloned()));
        list.sort();
        list.dedup();
        list
    });
    let addable = move || {
        let shown = modalities.get();
        OFFERED_WINDOW_MODALITIES
            .iter()
            .filter(|m| !shown.iter().any(|s| s == *m))
            .copied()
            .collect::<Vec<_>>()
    };

    let tool = Memo::new(move |_| prefs.resolved.with(|r| r.tool));
    let tool_from_site =
        move || prefs.with_mine(|p| p.tool.is_none()) && prefs.with_site(|p| p.tool.is_some());

    let sync_box = move |testid: &'static str,
                         label: &'static str,
                         value: fn(&crate::preferences::Resolved) -> bool,
                         mine: fn(&Preferences) -> Option<bool>,
                         field: fn(&mut SyncPrefs) -> &mut Option<bool>| {
        let checked = Memo::new(move |_| prefs.resolved.with(value));
        let from_site = move || {
            prefs.with_mine(|p| mine(p).is_none()) && prefs.with_site(|p| mine(p).is_some())
        };
        view! {
            <label class="pref-row pref-check">
                <input
                    type="checkbox"
                    data-testid=testid
                    prop:checked=move || checked.get()
                    on:change=move |ev| {
                        let on = event_target_checked(&ev);
                        prefs.update(|p| *field(&mut p.sync) = Some(on));
                    }
                />
                {move || tr(label)}
                {site_mark(from_site)}
            </label>
        }
    };

    let opacity = Memo::new(move |_| prefs.resolved.with(|r| r.seg_opacity));
    let outline = Memo::new(move |_| prefs.resolved.with(|r| r.seg_outline));

    let vrt_select = move |testid: &'static str, modality: Modality3d| {
        let current = Memo::new(move |_| prefs.resolved.with(|r| r.vrt_preset(modality)));
        let from_site = move || {
            let pick = |p: &Preferences| match modality {
                Modality3d::Ct => p.vrt.ct.is_some(),
                Modality3d::Mr => p.vrt.mr.is_some(),
            };
            prefs.with_mine(|p| !pick(p)) && prefs.with_site(pick)
        };
        view! {
            <select
                data-testid=testid
                prop:value=move || current.get()
                on:change=move |ev| {
                    let id = event_target_value(&ev);
                    prefs.update(|p| {
                        let slot = match modality {
                            Modality3d::Ct => &mut p.vrt.ct,
                            Modality3d::Mr => &mut p.vrt.mr,
                        };
                        *slot = Some(id);
                    });
                }
            >
                {crate::vrt::menu_presets(modality).into_iter().map(|p| view! {
                    <option value=p.id prop:selected=move || current.get() == p.id>
                        {move || crate::vrt::preset_label(p.id)}
                    </option>
                }).collect_view()}
            </select>
            {site_mark(from_site)}
        }
    };

    view! {
        <div class="pref-tab" data-testid="settings-display">
            <section class="pref-section">
                <h4>{move || tr("Fenêtres d'ouverture")}</h4>
                <p class="pref-help">{move || tr("La fenêtre où s'ouvrent les images en niveaux de gris de chaque modalité. Un état de présentation et votre propre fenêtrage l'emportent ; R y revient.")}</p>
                <For
                    each=move || modalities.get()
                    key=|m| m.clone()
                    children=move |m| window_row(prefs, m)
                />
                {move || {
                    let list = addable();
                    (!list.is_empty()).then(|| view! {
                        <select
                            class="pref-add"
                            data-testid="pref-window-add"
                            on:change=move |ev| {
                                let m = event_target_value(&ev);
                                if !m.is_empty() {
                                    added.update(|a| a.push(m));
                                }
                            }
                        >
                            <option value="" selected>{move || tr("Ajouter une modalité…")}</option>
                            {list.into_iter().map(|m| view! { <option value=m>{m}</option> }).collect_view()}
                        </select>
                    })
                }}
            </section>
            <section class="pref-section">
                <h4>{move || tr("Outil à l'ouverture")}</h4>
                <div class="pref-row">
                    <select
                        data-testid="pref-tool"
                        prop:value=move || tool.get().id()
                        on:change=move |ev| {
                            let id = event_target_value(&ev);
                            prefs.update(|p| p.tool = Some(id));
                        }
                    >
                        {Tool::ALL.into_iter().filter(|t| t.is_default_candidate()).map(|t| view! {
                            <option value=t.id() prop:selected=move || tool.get() == t>{move || tr(t.label())}</option>
                        }).collect_view()}
                    </select>
                    {site_mark(tool_from_site)}
                </div>
            </section>
            <section class="pref-section">
                <h4>{move || tr("Synchronisations")}</h4>
                {sync_box("pref-sync-slices", "Synchro coupes", |r| r.sync_slices, |p| p.sync.slices, |s| &mut s.slices)}
                {sync_box("pref-sync-voi", "Synchro W/L", |r| r.sync_voi, |p| p.sync.window, |s| &mut s.window)}
                {sync_box("pref-reference-lines", "Lignes de référence", |r| r.reference_lines, |p| p.sync.reference_lines, |s| &mut s.reference_lines)}
            </section>
            <section class="pref-section">
                <h4>{move || tr("Nouvelles segmentations")}</h4>
                <label class="pref-row">
                    {move || tr("Opacité")}
                    <input
                        type="range"
                        min="0"
                        max="1"
                        step="0.05"
                        data-testid="pref-seg-opacity"
                        prop:value=move || opacity.get().to_string()
                        on:change=move |ev| {
                            if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                prefs.update(|p| p.segmentation.opacity = Some(v.clamp(0.0, 1.0)));
                            }
                        }
                    />
                    <span class="pref-value">{move || format!("{:.0} %", opacity.get() * 100.0)}</span>
                </label>
                <label class="pref-row pref-check">
                    <input
                        type="checkbox"
                        data-testid="pref-seg-outline"
                        prop:checked=move || outline.get()
                        on:change=move |ev| {
                            let on = event_target_checked(&ev);
                            prefs.update(|p| p.segmentation.outline = Some(on));
                        }
                    />
                    {move || tr("Contour")}
                </label>
            </section>
            <section class="pref-section">
                <h4>{move || tr("Rendu 3D")}</h4>
                <label class="pref-row">
                    <span class="pref-modality">"CT"</span>
                    {vrt_select("pref-vrt-ct", Modality3d::Ct)}
                </label>
                <label class="pref-row">
                    <span class="pref-modality">{move || tr("IRM")}</span>
                    {vrt_select("pref-vrt-mr", Modality3d::Mr)}
                </label>
            </section>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_choices() {
        let w = |center, width| Some(DefaultWindow { center, width });
        assert_eq!(window_choice("CT", None), "file");
        assert_eq!(window_choice("CT", w(-600.0, 1500.0)), "lung");
        assert_eq!(window_choice("CT", w(-600.0, 1400.0)), "custom");
        assert_eq!(window_choice("MR", w(-600.0, 1500.0)), "custom");
    }
}
