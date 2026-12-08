//! The « PR » badge of a viewport and the list of the presentation states of
//! its series: choose one (or none), hide graphic layers, read the notices of
//! the applied state.

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::pr::{Notice, PresentationState, PresentationSummary};
use oxideviewer_core::sr::view::{format_date, format_time};
use wasm_bindgen::JsCast;

use crate::i18n::{tr, trf};

/// What is approximated or ignored in a presentation state, in words.
pub fn notice_text(n: &Notice) -> String {
    match n {
        Notice::ApproximatedVoiTable => {
            tr("Table de fenêtrage approchée par une fenêtre linéaire").to_owned()
        }
        Notice::ApproximatedPresentationLut => {
            tr("Table de présentation approchée par sa forme").to_owned()
        }
        Notice::ApproximatedModalityLut => {
            tr("Table de modalité approchée par une pente et une ordonnée").to_owned()
        }
        Notice::CompoundGraphics(n) => trf(
            "{n} graphique(s) composé(s) non dessiné(s)",
            &[("n", n.to_string())],
        ),
        Notice::MatrixUnits(n) => trf(
            "{n} élément(s) en unités de matrice non dessiné(s)",
            &[("n", n.to_string())],
        ),
        Notice::ImageOverlays(groups) => trf(
            "Surimpressions de l'image : {groups}",
            &[(
                "groups",
                groups
                    .iter()
                    .map(|g| format!("{g:04X}"))
                    .collect::<Vec<_>>()
                    .join(", "),
            )],
        ),
        Notice::XaMaskIgnored => tr("Soustraction (masque) XA ignorée").to_owned(),
        Notice::IccProfileIgnored => tr("Profil colorimétrique ICC ignoré").to_owned(),
        Notice::Malformed(what) => trf(
            "Élément mal formé ignoré : {what}",
            &[("what", what.clone())],
        ),
        Notice::PaletteIgnored => tr("Palette de couleurs non appliquée").to_owned(),
        Notice::WindowNotRescaled => {
            tr("Fenêtre appliquée telle quelle : Modality LUT incompatible").to_owned()
        }
        Notice::AmbiguousLutStart => {
            tr("Début de table ambigu (signé ou non) : lu comme non signé").to_owned()
        }
    }
}

/// « PR (n) » or « PR : label ».
fn badge_text(available: &[PresentationSummary], applied: Option<&str>) -> String {
    match applied {
        Some(sop) => {
            let label = available
                .iter()
                .find(|s| s.sop_instance_uid == sop)
                .map(|s| s.label.as_str())
                .filter(|l| !l.is_empty())
                .unwrap_or("PR");
            format!("PR : {label}")
        }
        None => format!("PR ({})", available.len()),
    }
}

/// Date and time of a state, « 03/11/2026 11:00 ».
fn when(s: &PresentationSummary) -> String {
    [format_date(&s.creation_date), format_time(&s.creation_time)]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The badge of a viewport, and the list it opens.
#[component]
pub fn PresentationMenu(
    /// States referencing the series, newest first.
    available: Signal<Vec<PresentationSummary>>,
    /// SOP Instance UID of the state applied to the cell.
    applied: Signal<Option<String>>,
    /// Whether the applied state concerns the shown image.
    applies: Signal<bool>,
    /// The applied state, once decoded.
    document: Signal<Option<Result<Arc<PresentationState>, String>>>,
    hidden_layers: RwSignal<Vec<String>>,
    on_choose: Callback<Option<String>>,
    /// Why a state could not be read, if it could not.
    error_of: Callback<String, Option<String>>,
    /// Series shown in the viewport: each state counts its images there.
    #[prop(into)]
    series_uid: String,
    /// Notices found while applying the state (not in the state itself).
    #[prop(optional)]
    extra_notices: Option<Signal<Vec<Notice>>>,
) -> impl IntoView {
    let extra_notices = extra_notices.unwrap_or_else(|| Signal::stored(Vec::new()));
    let series_uid = StoredValue::new(series_uid);
    let open = RwSignal::new(false);
    let root = NodeRef::<leptos::html::Div>::new();
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" && open.get_untracked() {
            open.set(false);
        }
    });
    let outside = window_event_listener(leptos::ev::pointerdown, move |ev| {
        if !open.get_untracked() {
            return;
        }
        let inside = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Node>().ok())
            .zip(root.get_untracked())
            .is_some_and(|(node, root)| root.contains(Some(&node)));
        if !inside {
            open.set(false);
        }
    });
    on_cleanup(move || {
        keys.remove();
        outside.remove();
    });
    let choose = move |sop: Option<String>| {
        open.set(false);
        on_choose.run(sop);
    };
    view! {
        <div class="pr-menu-root" node_ref=root>
            <button
                type="button"
                class="pr-badge"
                class:inactive=move || {
                    applied.with(Option::is_some) && document.with(Option::is_some) && !applies.get()
                }
                data-testid="pr-badge"
                data-applies=move || applies.get().to_string()
                data-count=move || available.with(Vec::len).to_string()
                aria-haspopup="listbox"
                aria-expanded=move || open.get().to_string()
                title=move || {
                    if applied.with(Option::is_none) {
                        None
                    } else if document.with(Option::is_none) {
                        // Chosen, still being read.
                        Some(tr("Chargement…"))
                    } else {
                        (!applies.get())
                            .then(|| tr("Image non concernée par cet état de présentation"))
                    }
                }
                on:click=move |_| open.update(|o| *o = !*o)
            >
                {move || available.with(|list| applied.with(|a| badge_text(list, a.as_deref())))}
            </button>
            {move || {
                open.get().then(|| {
                    view! {
                        <div class="pr-menu" data-testid="pr-menu" role="listbox">
                            <ul class="pr-options">
                                <li>
                                    <button
                                        type="button"
                                        class="pr-option"
                                        class:applied=move || applied.with(Option::is_none)
                                        data-testid="pr-option-none"
                                        on:click=move |_| choose(None)
                                    >
                                        {tr("Aucun")}
                                    </button>
                                </li>
                                <For
                                    each=move || available.get()
                                    key=|s| s.sop_instance_uid.clone()
                                    let:s
                                >
                                    {
                                        let images = series_uid.with_value(|uid| s.references_series(uid));
                                        pr_option(s, images, applied, error_of, choose)
                                    }
                                </For>
                            </ul>
                            {move || {
                                let doc = document.get().and_then(Result::ok)?;
                                let layers = doc.layer_names();
                                let mut notices = doc.notices.clone();
                                notices.extend(extra_notices.get());
                                Some(view! {
                                    <div class="pr-details">
                                        {(!layers.is_empty()).then(|| view! {
                                            <h4 data-testid="pr-layers-title">{tr("Calques")}</h4>
                                        })}
                                        {layers.into_iter().map(|name| {
                                            let n = name.clone();
                                            let checked = {
                                                let n = name.clone();
                                                move || hidden_layers.with(|h| !h.contains(&n))
                                            };
                                            view! {
                                                <label class="pr-layer-row">
                                                    <input
                                                        type="checkbox"
                                                        data-testid="pr-layer"
                                                        data-layer=name.clone()
                                                        prop:checked=checked
                                                        on:change=move |ev| {
                                                            let show = event_target_checked(&ev);
                                                            hidden_layers.update(|h| {
                                                                h.retain(|l| l != &n);
                                                                if !show {
                                                                    h.push(n.clone());
                                                                }
                                                            });
                                                        }
                                                    />
                                                    {name}
                                                </label>
                                            }
                                        }).collect_view()}
                                        {(!notices.is_empty()).then(|| view! {
                                            <h4 data-testid="pr-notices-title">{tr("Avis")}</h4>
                                        })}
                                        {notices.iter().map(|n| view! {
                                            <p class="pr-notice" data-testid="pr-notice">{notice_text(n)}</p>
                                        }).collect_view()}
                                    </div>
                                })
                            }}
                        </div>
                    }
                })
            }}
        </div>
    }
}

/// One state of the list; `images`: how many images of the shown series it
/// references.
fn pr_option(
    s: PresentationSummary,
    images: usize,
    applied: Signal<Option<String>>,
    error_of: Callback<String, Option<String>>,
    choose: impl Fn(Option<String>) + Copy + 'static,
) -> impl IntoView {
    let supported = s.kind.is_supported();
    let sop = s.sop_instance_uid.clone();
    let reason = {
        let sop = sop.clone();
        move || {
            if !supported {
                Some(tr("Non pris en charge").to_owned())
            } else {
                error_of.run(sop.clone())
            }
        }
    };
    let disabled = {
        let reason = reason.clone();
        move || reason().is_some()
    };
    let label = if s.label.is_empty() {
        tr("(sans libellé)").to_owned()
    } else {
        s.label.clone()
    };
    let meta = [s.creator.clone(), when(&s)]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let count = trf("{n} image(s)", &[("n", images.to_string())]);
    view! {
        <li>
            <button
                type="button"
                class="pr-option"
                class:disabled=disabled.clone()
                class:applied={
                    let sop = sop.clone();
                    move || applied.with(|a| a.as_deref() == Some(sop.as_str()))
                }
                data-testid="pr-option"
                data-sop=sop.clone()
                data-disabled={
                    let disabled = disabled.clone();
                    move || disabled().to_string()
                }
                data-applied={
                    let sop = sop.clone();
                    move || applied.with(|a| a.as_deref() == Some(sop.as_str())).to_string()
                }
                aria-disabled={
                    let disabled = disabled.clone();
                    move || disabled().to_string()
                }
                on:click={
                    let sop = sop.clone();
                    move |_| {
                        // A state that could not be read may be tried again;
                        // one that cannot be displayed never.
                        if supported {
                            choose(Some(sop.clone()));
                        }
                    }
                }
            >
                <span class="pr-option-label">{label}</span>
                {(!s.description.is_empty()).then(|| view! {
                    <span class="pr-option-description">{s.description.clone()}</span>
                })}
                <span class="pr-option-meta">{meta}</span>
                <span class="pr-option-meta">{count}</span>
                {move || reason().map(|r| view! {
                    <span class="pr-option-reason" data-testid="pr-option-reason">{r}</span>
                })}
            </button>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::pr::Notice;

    #[test]
    fn every_notice_has_a_text() {
        let all = [
            Notice::ApproximatedVoiTable,
            Notice::ApproximatedPresentationLut,
            Notice::ApproximatedModalityLut,
            Notice::CompoundGraphics(2),
            Notice::MatrixUnits(1),
            Notice::ImageOverlays(vec![0x6000, 0x6002]),
            Notice::XaMaskIgnored,
            Notice::IccProfileIgnored,
            Notice::Malformed("x".into()),
            Notice::PaletteIgnored,
            Notice::WindowNotRescaled,
            Notice::AmbiguousLutStart,
        ];
        for lang in crate::i18n::Lang::ALL {
            crate::i18n::set_lang(lang);
            for n in &all {
                assert!(!notice_text(n).trim().is_empty(), "{n:?}");
            }
        }
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        assert_ne!(notice_text(&all[0]), {
            crate::i18n::set_lang(crate::i18n::Lang::En);
            let en = notice_text(&all[0]);
            crate::i18n::set_lang(crate::i18n::Lang::Fr);
            en
        });
    }
}
