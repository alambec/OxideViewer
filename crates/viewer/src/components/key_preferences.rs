//! The « Raccourcis » tab of the settings (BF-28, EF-28.2): every action of the key table
//! with its keys in force, « Modifier » (the next key typed in `key-capture`), « Ajouter »
//! a second one, « Retirer », « Par défaut »; a key taken from another action says so on
//! that action's row. The fixed keys are listed below, greyed. Also `kbd_combos`, the keys
//! of a row as `<kbd>`, shared with the shortcuts' popup.

use std::collections::BTreeMap;

use leptos::prelude::*;

use crate::i18n::{tr, trf};
use crate::keymap::{KeyAction, KeyContext, display, normalize};
use crate::preferences::UserPreferences;
use crate::shortcuts::{FIXED, POINTER_TOKENS};

/// Key combinations as `<kbd>`, « / » between them, « + » inside one.
pub fn kbd_combos(combos: Vec<Vec<String>>) -> impl IntoView {
    combos
        .into_iter()
        .enumerate()
        .map(|(i, combo)| {
            view! {
                {(i > 0).then(|| view! { <span class="kbd-or" aria-hidden="true">"/"</span> })}
                {combo
                    .into_iter()
                    .enumerate()
                    .map(|(j, key)| {
                        let pointer = POINTER_TOKENS.contains(&key.as_str());
                        let shown = display(&key);
                        view! {
                            {(j > 0).then(|| view! { <span class="kbd-plus" aria-hidden="true">"+"</span> })}
                            <kbd class:kbd-pointer=pointer data-key=key>{shown}</kbd>
                        }
                        .into_any()
                    })
                    .collect_view()}
            }
        })
        .collect_view()
}

/// The groups of the tab: the 2D keys (shared ones with the 3D said so), the 3D keys, the
/// tools.
fn groups() -> Vec<(&'static str, &'static str, Vec<KeyAction>)> {
    let all = KeyAction::all();
    let image = all
        .iter()
        .copied()
        .filter(|a| a.contexts().contains(&KeyContext::Image) && !matches!(a, KeyAction::Tool(_)))
        .collect();
    let volume = all
        .iter()
        .copied()
        .filter(|a| a.contexts() == [KeyContext::Volume])
        .collect();
    let tools = all
        .iter()
        .copied()
        .filter(|a| matches!(a, KeyAction::Tool(_)))
        .collect();
    vec![
        ("image", "Images", image),
        ("volume", "3D", volume),
        ("tools", "Outils", tools),
    ]
}

/// The tab of `prefs` (open on a user).
#[component]
pub fn KeyPreferences(prefs: UserPreferences) -> impl IntoView {
    // The action whose next key is awaited, and whether it is a second key.
    let capture = RwSignal::new(None::<(KeyAction, bool)>);
    // What a change did to a row (a key taken from it, a key refused), by action id.
    let notes = RwSignal::new(BTreeMap::<String, String>::new());
    let keymap = Memo::new(move |_| prefs.resolved.with(|r| r.keymap.clone()));
    let site = Memo::new(move |_| prefs.resolved.with(|r| r.site_keymap.clone()));
    let save = move |km: &crate::keymap::Keymap| {
        let site = site.get_untracked();
        prefs.update(|p| p.keys = km.diff(&site));
    };
    let taken_notes = move |key: &str, by: KeyAction, losers: Vec<KeyAction>| {
        notes.update(|n| {
            n.remove(&by.id());
            for l in losers {
                n.insert(
                    l.id(),
                    trf(
                        "« {key} » reprise par « {action} »",
                        &[("key", display(key)), ("action", tr(by.label()).to_owned())],
                    ),
                );
            }
        });
    };
    let on_capture = move |ev: leptos::ev::KeyboardEvent| {
        // Never to the viewer nor to the dialog (Escape cancels the capture only).
        ev.prevent_default();
        ev.stop_propagation();
        let Some((action, add)) = capture.get_untracked() else {
            return;
        };
        if ev.repeat() {
            return;
        }
        let key = ev.key();
        if key == "Escape" {
            capture.set(None);
            return;
        }
        // A modifier alone: wait for the key it goes with.
        if normalize(&key).is_none()
            && matches!(
                key.as_str(),
                "Shift" | "Control" | "Alt" | "AltGraph" | "Meta"
            )
        {
            return;
        }
        let mut km = keymap.get_untracked();
        match km.assign(action, &key, add) {
            Ok(losers) => {
                save(&km);
                taken_notes(&normalize(&key).unwrap_or(key), action, losers);
            }
            Err(why) => notes.update(|n| {
                n.insert(action.id(), tr(why).to_owned());
            }),
        }
        capture.set(None);
    };
    let capture_ref = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if capture.get().is_some()
            && let Some(input) = capture_ref.get()
        {
            let _ = input.focus();
        }
    });

    let row = move |action: KeyAction| {
        let id = action.id();
        let keys = Memo::new(move |_| keymap.with(|k| k.keys(action).to_vec()));
        let differs = Memo::new(move |_| site.with(|s| s.keys(action) != keys.get().as_slice()));
        let capturing = move || capture.get().is_some_and(|(a, _)| a == action);
        let note_id = id.clone();
        let note = move || notes.with(|n| n.get(&note_id).cloned());
        let shared = action.contexts().len() == 2;
        view! {
            <li class="key-row" class:changed=move || differs.get() data-testid=format!("key-row-{id}")>
                <span class="key-label">
                    {move || tr(action.label())}
                    {shared.then(|| view! { <small class="key-shared">{move || tr("2D et 3D")}</small> })}
                </span>
                <span class="key-keys" data-testid=format!("key-keys-{id}")>
                    {move || {
                        if capturing() {
                            view! {
                                <input
                                    class="key-capture"
                                    readonly
                                    data-testid="key-capture"
                                    node_ref=capture_ref
                                    placeholder=move || tr("Appuyez sur une touche…")
                                    on:keydown=on_capture
                                    on:blur=move |_| capture.set(None)
                                />
                            }
                            .into_any()
                        } else if keys.with(Vec::is_empty) {
                            view! { <span class="key-none">{move || tr("aucune")}</span> }.into_any()
                        } else {
                            kbd_combos(keys.get().into_iter().map(|k| vec![k]).collect()).into_any()
                        }
                    }}
                </span>
                <span class="key-actions">
                    <button
                        type="button"
                        data-testid=format!("key-edit-{id}")
                        on:mousedown=|ev| ev.prevent_default()
                        on:click=move |_| capture.set(Some((action, false)))
                    >
                        {move || tr("Modifier")}
                    </button>
                    {move || (keys.with(|k| k.len() == 1)).then(|| view! {
                        <button
                            type="button"
                            data-testid=format!("key-add-{}", action.id())
                            on:mousedown=|ev| ev.prevent_default()
                            on:click=move |_| capture.set(Some((action, true)))
                        >
                            {move || tr("Ajouter")}
                        </button>
                    })}
                    {move || (!keys.with(Vec::is_empty)).then(|| view! {
                        <button
                            type="button"
                            data-testid=format!("key-clear-{}", action.id())
                            on:click=move |_| {
                                let mut km = keymap.get_untracked();
                                km.clear(action);
                                save(&km);
                                notes.update(|n| { n.remove(&action.id()); });
                            }
                        >
                            {move || tr("Retirer")}
                        </button>
                    })}
                    {move || differs.get().then(|| view! {
                        <button
                            type="button"
                            data-testid=format!("key-restore-{}", action.id())
                            on:click=move |_| {
                                let mut km = keymap.get_untracked();
                                let losers = km.restore(action, &site.get_untracked());
                                save(&km);
                                let first = km.keys(action).first().cloned().unwrap_or_default();
                                taken_notes(&first, action, losers);
                            }
                        >
                            {move || tr("Par défaut")}
                        </button>
                    })}
                </span>
                {move || note().map(|text| view! {
                    <span class="key-note" data-testid=format!("key-note-{}", action.id())>{text}</span>
                })}
            </li>
        }
    };

    let coarse = window()
        .match_media("(pointer: coarse)")
        .ok()
        .flatten()
        .is_some_and(|q| q.matches());
    view! {
        <div class="pref-tab key-tab" data-testid="settings-keys">
            {coarse.then(|| view! {
                <p class="pref-help" data-testid="keys-touch-note">
                    {move || tr("Ces raccourcis servent avec un clavier physique.")}
                </p>
            })}
            {groups().into_iter().map(|(gid, title, actions)| view! {
                <section class="pref-section" data-testid=format!("key-group-{gid}")>
                    <h4>{move || tr(title)}</h4>
                    {(gid == "tools").then(|| view! {
                        <p class="pref-help">{move || tr("Aucune touche par défaut : donnez-en une aux outils que vous prenez souvent.")}</p>
                    })}
                    <ul class="key-list">
                        {actions.into_iter().map(row).collect_view()}
                    </ul>
                </section>
            }).collect_view()}
            <section class="pref-section key-fixed" data-testid="key-group-fixed">
                <h4>{move || tr("Touches fixes")}</h4>
                <p class="pref-help">{move || tr("Celles des dialogues, des tracés, de la vue du faisceau et des cases vidéo, ECG et audio ne se réassignent pas.")}</p>
                <ul class="key-list">
                    {FIXED.iter().filter(|f| f.group != "pointer").map(|f| {
                        let combos: Vec<Vec<String>> = f
                            .combos
                            .iter()
                            .map(|c| c.iter().map(|k| (*k).to_owned()).collect())
                            .collect();
                        view! {
                            <li class="key-row key-row-fixed" data-testid=format!("key-fixed-{}", f.id)>
                                <span class="key-label">
                                    {move || tr(f.label)}
                                    {f.note.map(|n| view! { <small class="key-shared">{move || tr(n)}</small> })}
                                </span>
                                <span class="key-keys">{kbd_combos(combos)}</span>
                            </li>
                        }
                    }).collect_view()}
                </ul>
            </section>
        </div>
    }
}
