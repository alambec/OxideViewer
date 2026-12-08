//! Banner offering back the reading draft kept in this browser (BF-19):
//! when it was saved and what it holds, « Reprendre » and « Ignorer »; then,
//! after a restore, the layers it had to leave out.

use leptos::prelude::*;
use wasm_bindgen::JsValue;

use crate::drafts::DraftSummary;
use crate::i18n::{Lang, lang, tr, trf};

/// Day and time of `ms` (local time) as the banner writes them: `18/11`
/// (`18.11.` in German) and `14:32`.
fn date_and_time(ms: f64) -> (String, String) {
    let d = js_sys::Date::new(&JsValue::from_f64(ms));
    let (day, month) = (d.get_date(), d.get_month() + 1);
    let date = match lang() {
        Lang::De => format!("{day:02}.{month:02}."),
        _ => format!("{day:02}/{month:02}"),
    };
    (date, format!("{:02}:{:02}", d.get_hours(), d.get_minutes()))
}

/// What the banner says of the drafts found (`entries`: each study's name
/// and summary, the current first), saved last on `date` at `time`: with
/// one study, its counts alone, as before BF-06; with several, each study
/// named (« Courant : 2 couche(s), 0 mesure(s) · Antérieur du 30/10/2025 :
/// … »). The key images are told only for a draft holding some.
pub fn banner_text(date: String, time: String, entries: &[(String, DraftSummary)]) -> String {
    if let [(_, summary)] = entries {
        let mut vars = vec![
            ("date", date),
            ("heure", time),
            ("n", summary.layers.to_string()),
            ("m", summary.annotations.to_string()),
        ];
        // The text of the drafts without key images stays what it was.
        if summary.key_images == 0 {
            return trf(
                "Brouillon du {date} à {heure} : {n} couche(s), {m} mesure(s)",
                &vars,
            );
        }
        vars.push(("k", summary.key_images.to_string()));
        return trf(
            "Brouillon du {date} à {heure} : {n} couche(s), {m} mesure(s), {k} image(s) clé(s)",
            &vars,
        );
    }
    let counts = |s: &DraftSummary| {
        let mut vars = vec![
            ("n", s.layers.to_string()),
            ("m", s.annotations.to_string()),
        ];
        if s.key_images == 0 {
            return trf("{n} couche(s), {m} mesure(s)", &vars);
        }
        vars.push(("k", s.key_images.to_string()));
        trf("{n} couche(s), {m} mesure(s), {k} image(s) clé(s)", &vars)
    };
    let list: Vec<String> = entries
        .iter()
        .map(|(name, s)| {
            trf(
                "{study} : {counts}",
                &[("study", name.clone()), ("counts", counts(s))],
            )
        })
        .collect();
    trf(
        "Brouillons du {date} à {heure} : {list}",
        &[("date", date), ("heure", time), ("list", list.join(" · "))],
    )
}

/// The drafts found for the open studies (`entries`: each study's name and
/// summary, the current first), waiting for one answer for all.
#[component]
pub fn DraftBanner(
    entries: Vec<(String, DraftSummary)>,
    on_restore: Callback<()>,
    on_ignore: Callback<()>,
) -> impl IntoView {
    let latest = entries
        .iter()
        .map(|(_, s)| s.saved_at_ms)
        .fold(f64::MIN, f64::max);
    let text = move || {
        let (date, time) = date_and_time(latest);
        banner_text(date, time, &entries)
    };
    view! {
        <div class="draft-banner" data-testid="draft-banner" role="status">
            <span class="draft-text">
                {text}
                <span class="hint">{move || tr(" — non enregistré sur le PACS, gardé dans ce navigateur.")}</span>
            </span>
            <button
                class="primary"
                data-testid="draft-restore"
                title=move || tr("Remettre les segmentations, les mesures et les images clés de ce brouillon")
                on:click=move |_| on_restore.run(())
            >
                {move || tr("Reprendre")}
            </button>
            <button
                data-testid="draft-ignore"
                title=move || tr("Effacer ce brouillon de ce navigateur")
                on:click=move |_| on_ignore.run(())
            >
                {move || tr("Ignorer")}
            </button>
        </div>
    }
}

/// What a restore had to leave out, with a cross closing it.
#[component]
pub fn DraftNotice(text: String, on_close: Callback<()>) -> impl IntoView {
    view! {
        <div class="draft-banner" data-testid="draft-rejected" role="status">
            <span class="draft-text">{text}</span>
            <button
                type="button"
                class="icon status-close"
                data-testid="draft-rejected-close"
                title=move || tr("Fermer")
                aria-label=move || tr("Fermer")
                on:click=move |_| on_close.run(())
            >
                <svg class="btn-icon" viewBox="0 0 16 16" width="10" height="10" aria-hidden="true">
                    <path d="M3.5 3.5l9 9M12.5 3.5l-9 9" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" />
                </svg>
            </button>
        </div>
    }
}

/// What the banner says of the layers a restore left out: those whose
/// series no longer has the images they were drawn on, and unreadable ones.
pub fn rejected_text(geometry: usize, unreadable: usize) -> Option<String> {
    let mut parts = Vec::new();
    if geometry > 0 {
        parts.push(trf(
            "{n} couche(s) du brouillon écartée(s) : la série n'a plus les mêmes images.",
            &[("n", geometry.to_string())],
        ));
    }
    if unreadable > 0 {
        parts.push(trf(
            "{n} couche(s) du brouillon illisible(s), écartée(s).",
            &[("n", unreadable.to_string())],
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, set_lang};

    fn summary(layers: usize, annotations: usize, key_images: usize) -> DraftSummary {
        DraftSummary {
            saved_at_ms: 0.0,
            layers,
            annotations,
            key_images,
        }
    }

    #[test]
    fn banner_with_one_study_reads_as_before() {
        set_lang(Lang::Fr);
        let one = |s| banner_text("18/11".into(), "14:32".into(), &[("Courant".into(), s)]);
        assert_eq!(
            one(summary(2, 1, 0)),
            "Brouillon du 18/11 à 14:32 : 2 couche(s), 1 mesure(s)"
        );
        assert_eq!(
            one(summary(0, 0, 3)),
            "Brouillon du 18/11 à 14:32 : 0 couche(s), 0 mesure(s), 3 image(s) clé(s)"
        );
    }

    #[test]
    fn banner_groups_the_drafts_by_study() {
        set_lang(Lang::Fr);
        let text = banner_text(
            "18/11".into(),
            "14:32".into(),
            &[
                ("Courant".into(), summary(2, 0, 0)),
                ("Antérieur du 30/10/2025".into(), summary(0, 1, 1)),
            ],
        );
        assert_eq!(
            text,
            "Brouillons du 18/11 à 14:32 : Courant : 2 couche(s), 0 mesure(s) · Antérieur du 30/10/2025 : 0 couche(s), 1 mesure(s), 1 image(s) clé(s)"
        );
        set_lang(Lang::En);
        assert!(
            banner_text(
                "11/18".into(),
                "14:32".into(),
                &[
                    ("Current".into(), summary(1, 0, 0)),
                    ("Prior of 2025-10-30".into(), summary(0, 1, 0))
                ]
            )
            .starts_with("Drafts of 11/18 at 14:32: Current: 1 layer(s), 0 measurement(s) · ")
        );
    }
}
