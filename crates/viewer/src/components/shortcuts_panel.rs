//! The content of the « Raccourcis clavier » popup (BF-28), linked in the preferences'
//! module (`preferences_ui`) only: a search, chips per context, every key as the key table
//! has them now (`shortcuts::shortcut_groups`), « Modifier les raccourcis… ». The app keeps
//! the popup's shell (`shortcuts_dialog`: button, `?`, backdrop, Escape).

use leptos::prelude::*;

use crate::components::key_preferences::kbd_combos;
use crate::i18n::{lang, tr, trf};
use crate::preferences::UserPreferences;
use crate::shortcuts::{ShortcutContext, matches, shortcut_groups};

fn lock_icon() -> impl IntoView {
    view! {
        <svg class="shortcut-lock" viewBox="0 0 12 12" width="11" height="11" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.3">
            <rect x="2" y="5.3" width="8" height="5.5" rx="1" />
            <path d="M4 5.3V3.8a2 2 0 0 1 4 0v1.5" />
        </svg>
    }
}

/// The popup's content: `context` is what the active cell shows (the first filter, said
/// « case active »), `on_edit` opens the settings on « Raccourcis », `on_close` closes.
#[component]
pub fn ShortcutsPanel(
    prefs: UserPreferences,
    context: Option<ShortcutContext>,
    on_edit: Callback<()>,
    on_close: Callback<()>,
) -> impl IntoView {
    // The filter: `None` is « Tout ».
    let filter = RwSignal::new(context);
    let query = RwSignal::new(String::new());
    let groups = Memo::new(move |_| {
        let l = lang();
        prefs
            .resolved
            .with(|r| shortcut_groups(&r.keymap, &r.site_keymap, l, false))
    });
    let search_ref = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(input) = search_ref.get() {
            let coarse = window()
                .match_media("(pointer: coarse)")
                .ok()
                .flatten()
                .is_some_and(|q| q.matches());
            if !coarse {
                let _ = input.focus();
            }
        }
    });
    let chip = move |c: Option<ShortcutContext>| {
        let id = c.map_or("all", ShortcutContext::id);
        let label = move || tr(c.map_or("Tout", ShortcutContext::label));
        let here = c.is_some() && c == context;
        view! {
            <button
                type="button"
                class="shortcuts-chip"
                data-testid=format!("shortcuts-ctx-{id}")
                aria-pressed=move || (filter.get() == c).to_string()
                on:click=move |_| filter.set(c)
            >
                {label}
                {here.then(|| view! { <span class="shortcuts-here">{move || tr("case active")}</span> })}
            </button>
        }
    };
    let body = move || {
        let q = query.get();
        let searching = !q.trim().is_empty();
        let l = lang();
        let shown: Vec<_> = groups.with(|groups| {
            groups
                .iter()
                // A search looks everywhere.
                .filter(|g| searching || g.shown_in(filter.get()))
                .filter_map(|g| {
                    let rows: Vec<_> = g
                        .rows
                        .iter()
                        .filter(|r| matches(r, &q, l))
                        .cloned()
                        .collect();
                    (!rows.is_empty()).then(|| (g.id, g.title.clone(), g.note.clone(), rows))
                })
                .collect()
        });
        if shown.is_empty() {
            return view! {
                <p class="shortcuts-empty" data-testid="shortcuts-empty">
                    {trf("Aucun raccourci ne correspond à « {q} ».", &[("q", q.trim().to_owned())])}
                </p>
            }
            .into_any();
        }
        shown
            .into_iter()
            .map(|(id, title, note, rows)| {
                view! {
                    <section class="shortcuts-group" data-testid=format!("shortcuts-group-{id}")>
                        <h4>{title}{note.map(|n| view! { <small>{n}</small> })}</h4>
                        {rows.into_iter().map(|row| view! {
                            <div
                                class="shortcut-row"
                                class:changed=row.changed
                                class:fixed=row.fixed
                                data-testid=format!("shortcut-row-{}", row.id)
                            >
                                <span class="shortcut-what">
                                    {row.label}
                                    {row.note.map(|n| view! { <span class="shortcut-note">{n}</span> })}
                                </span>
                                <span class="shortcut-keys">
                                    {if row.combos.is_empty() {
                                        view! { <span class="key-none">{tr("aucune")}</span> }.into_any()
                                    } else {
                                        kbd_combos(row.combos).into_any()
                                    }}
                                    {row.fixed.then(lock_icon)}
                                </span>
                            </div>
                        }).collect_view()}
                    </section>
                }
            })
            .collect_view()
            .into_any()
    };
    view! {
        <div class="shortcuts-head">
            <h3 id="shortcuts-title">{move || tr("Raccourcis clavier")}</h3>
            <label class="shortcuts-search">
                <span class="visually-hidden">{move || tr("Chercher")}</span>
                <input
                    type="search"
                    data-testid="shortcuts-search"
                    node_ref=search_ref
                    autocomplete="off"
                    placeholder=move || tr("Chercher une action ou une touche")
                    prop:value=move || query.get()
                    on:input=move |ev| query.set(event_target_value(&ev))
                />
            </label>
            <button
                type="button"
                class="icon shortcuts-close"
                data-testid="shortcuts-close"
                aria-label=move || tr("Fermer")
                title=move || tr("Fermer")
                on:click=move |_| on_close.run(())
            >
                "×"
            </button>
        </div>
        <div class="shortcuts-chips" role="group" aria-label=move || tr("Contexte")>
            {chip(None)}
            {ShortcutContext::ALL.into_iter().map(|c| chip(Some(c))).collect_view()}
        </div>
        <div class="shortcuts-body"><div class="shortcuts-columns">{body}</div></div>
        <div class="shortcuts-foot">
            <span class="shortcuts-legend">{lock_icon()}{move || tr("touche fixe")}</span>
            <span class="shortcuts-legend"><kbd class="changed-sample">"M"</kbd>{move || tr("modifiée par vous")}</span>
            <span class="settings-actions-gap"></span>
            <button type="button" data-testid="shortcuts-edit" on:click=move |_| on_edit.run(())>
                {move || tr("Modifier les raccourcis…")}
            </button>
        </div>
    }
}
