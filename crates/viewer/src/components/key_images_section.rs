//! « Images clés » section at the top of the « Mesures » tab (BF-26,
//! decision 8): the title `K` marks with, the description written in each
//! KOS, one row per key image (title, series, slice, notes, jump, removal),
//! « Enregistrer les images clés » and « Télécharger ».

use std::collections::HashSet;

use leptos::prelude::*;
use oxideviewer_core::kos::KeyObjectTitle;

use crate::app::WriteAccess;
use crate::components::icons::target_icon;
use crate::components::status_message::StatusMessage;
use crate::i18n::{tr, trf};
use crate::key_images::{KeyImage, KeyImageStore, PresentationRef, order_rows, title_label};
use crate::studies::{StudyTag, sections};

/// The `<option>`s of a title menu: the offered titles, and `current` when
/// it is another one (read from a KOS), so that it stays shown.
fn title_options(current: &KeyObjectTitle) -> AnyView {
    let mut titles: Vec<KeyObjectTitle> = KeyObjectTitle::offered().to_vec();
    if !titles.contains(current) {
        titles.push(current.clone());
    }
    titles
        .into_iter()
        .map(|t| {
            let selected = &t == current;
            view! {
                <option value=t.code().value selected=selected>{title_label(&t)}</option>
            }
        })
        .collect_view()
        .into_any()
}

/// « coupe i/n », or « frame f » when the slice is unknown.
fn position(k: &KeyImage) -> String {
    match (k.slice, k.slices, k.frame) {
        (Some(slice), Some(n), _) => trf(
            "coupe {i}/{n}",
            &[("i", (slice + 1).to_string()), ("n", n.to_string())],
        ),
        (_, _, Some(f)) => trf("frame {f}", &[("f", f.to_string())]),
        _ => String::new(),
    }
}

/// « S3 Thorax »: number and description of the image's series.
fn series_text(k: &KeyImage) -> String {
    let number = k.series_number.map(|n| format!("S{n}")).unwrap_or_default();
    let text = format!("{number} {}", k.series_description);
    let text = text.trim();
    if text.is_empty() {
        tr("(série sans description)").to_owned()
    } else {
        text.to_owned()
    }
}

#[component]
pub fn KeyImagesSection(
    key_images: KeyImageStore,
    /// Shows key image `id` (its series, slice and presentation state).
    on_jump: Callback<u32>,
    /// Stores the list on the PACS as KOS documents.
    on_save: Callback<()>,
    /// Saves the same KOS as files (`allowDownload` only).
    on_download: Option<Callback<()>>,
    /// Whether the presentation state a key image goes with is missing from
    /// the study (tracked).
    pr_missing: Callback<PresentationRef, bool>,
    /// Outcome of the last save or load of key images.
    status: RwSignal<Option<Result<String, String>>>,
    /// A save, load or download of key images runs.
    #[prop(into)]
    busy: Signal<bool>,
    /// A save runs (« Envoi… »).
    saving: RwSignal<bool>,
    /// The study of a key image, only when several studies are open
    /// (tracked; BF-06): the list is then grouped by study.
    #[prop(optional)]
    study_of: Option<Callback<KeyImage, Option<StudyTag>>>,
) -> impl IntoView {
    let writable = WriteAccess::current();
    let rows = move || {
        let mut list = key_images.images();
        order_rows(&mut list);
        let unsaved: HashSet<u32> = key_images.unsaved().iter().map(|k| k.id).collect();
        let row = |k: KeyImage| {
            let id = k.id;
            let saved = !unsaved.contains(&id);
            let options = title_options(&k.title);
            let rejected = k.title.is_rejection().then(|| {
                    view! { <span class="key-image-flag rejected" data-testid="key-image-rejected">{tr("rejet")}</span> }
                });
            // An image made of what a cell showed: said, with what it is made of.
            let derived_kind = k.derived.as_ref().map(|d| match d.view {
                crate::key_images::DerivedView::Plane { .. } => "plane",
                crate::key_images::DerivedView::Capture => "capture",
            });
            let derived = k.derived.as_ref().map(|d| {
                let text = match &d.view {
                    crate::key_images::DerivedView::Plane {
                        slab: Some(slab), ..
                    } => trf(
                        "image reconstruite, épaisseur {mode} de {mm} mm",
                        &[
                            ("mode", crate::key_images::slab_mode_label(slab).to_owned()),
                            ("mm", crate::key_images::thickness_label(slab)),
                        ],
                    ),
                    crate::key_images::DerivedView::Plane { .. } => {
                        tr("image reconstruite").to_owned()
                    }
                    crate::key_images::DerivedView::Capture => tr("capture de la vue").to_owned(),
                };
                view! { <span class="key-image-note" data-testid="key-image-derived">{text}</span> }
            });
            let slab = k.slab_note().map(|note| {
                view! { <span class="key-image-note" data-testid="key-image-slab">{note}</span> }
            });
            let pr = k.presentation.clone().map(|p| {
                    if pr_missing.run(p) {
                        view! { <span class="key-image-note" data-testid="key-image-pr-missing">{tr("état de présentation absent de l'étude")}</span> }.into_any()
                    } else {
                        view! { <span class="key-image-flag" data-testid="key-image-pr" title=tr("Montrée avec un état de présentation")>"PR"</span> }.into_any()
                    }
                });
            let place = match k.unplaced {
                    Some(why) => view! {
                        <span class="key-image-place measurement-unplaced" data-testid="key-image-unplaced">{why.message()}</span>
                    }
                    .into_any(),
                    // A capture has no slice.
                    None if k.slice.is_none() && k.derived.is_some() => view! {
                        <span class="key-image-place">{series_text(&k)}</span>
                    }
                    .into_any(),
                    None => view! {
                        <span class="key-image-place">{series_text(&k)}" · "{position(&k)}</span>
                    }
                    .into_any(),
                };
            let jump = k.unplaced.is_none().then(|| {
                view! {
                    <button
                        class="icon"
                        data-testid=format!("key-image-jump-{id}")
                        title=move || tr("Afficher l'image")
                        aria-label=move || tr("Afficher l'image")
                        on:click=move |_| on_jump.run(id)
                    >
                        {target_icon()}
                    </button>
                }
            });
            view! {
                <li
                    class="key-image-row"
                    class:unsaved=!saved
                    data-testid=format!("key-image-{id}")
                    data-key-image="true"
                    data-saved=saved.to_string()
                    data-title=k.title.code().value
                    data-derived=derived_kind
                >
                    <select
                        data-testid=format!("key-image-title-{id}")
                        aria-label=move || tr("Titre de l'image clé")
                        on:change=move |ev| {
                            if let Some(t) = KeyObjectTitle::from_code_value(&event_target_value(&ev)) {
                                key_images.retitle(id, t);
                            }
                        }
                    >
                        {options}
                    </select>
                    {jump}
                    <button
                        class="icon"
                        data-testid=format!("key-image-remove-{id}")
                        title=move || tr("Retirer")
                        aria-label=move || tr("Retirer")
                        on:click=move |_| key_images.remove(id)
                    >
                        "✕"
                    </button>
                    <div class="key-image-info">{place}{derived}{slab}{pr}{rejected}</div>
                </li>
            }
        };
        let tags: Vec<Option<StudyTag>> = list
            .iter()
            .map(|k| study_of.and_then(|f| f.run(k.clone())))
            .collect();
        if tags.iter().all(Option::is_none) {
            let rows = list.into_iter().map(row).collect_view();
            return view! { <ul class="key-image-rows">{rows}</ul> }.into_any();
        }
        // Several studies open: a section per study, the current first.
        let tagged: Vec<(KeyImage, Option<StudyTag>)> = list.into_iter().zip(tags).collect();
        sections(tagged, |(_, t)| t.clone())
            .into_iter()
            .map(|(tag, items)| {
                let (uid, name) = tag.map_or_else(
                    || (String::new(), tr("Hors des examens ouverts").to_owned()),
                    |t| (t.uid, t.name),
                );
                let rows = items.into_iter().map(|(k, _)| row(k)).collect_view();
                view! {
                    <h3 class="key-images-study" data-testid=format!("key-images-study-{uid}")>{name}</h3>
                    <ul class="key-image-rows" data-study-uid=uid>{rows}</ul>
                }
            })
            .collect_view()
            .into_any()
    };
    let current_options = move || title_options(&key_images.title());
    view! {
        <section class="key-images" data-testid="key-images">
            <h2>{move || trf("Images clés ({n})", &[("n", key_images.len().to_string())])}</h2>
            <label class="key-images-field">
                <span>{move || tr("Titre pour K")}</span>
                <select
                    data-testid="key-title"
                    on:change=move |ev| {
                        if let Some(t) = KeyObjectTitle::from_code_value(&event_target_value(&ev)) {
                            key_images.set_title(t);
                        }
                    }
                >
                    {current_options}
                </select>
            </label>
            <input
                type="text"
                data-testid="key-description"
                placeholder=move || tr("Description (facultative)")
                prop:value=move || key_images.description.get()
                on:change=move |ev| key_images.description.set(event_target_value(&ev))
            />
            {rows}
            {move || {
                key_images
                    .is_empty()
                    .then(|| view! { <p class="hint" data-testid="key-images-empty">{move || tr("Aucune image clé : K marque l'image affichée.")}</p> })
            }}
            <div class="key-images-actions">
                <button
                    class="primary"
                    data-testid="save-ko"
                    title=move || tr(if !writable {
                        "Album en lecture seule"
                    } else if !key_images.is_empty() && !key_images.has_unsaved() {
                        "Toutes les images clés sont enregistrées sur le PACS"
                    } else {
                        "Enregistre les images clés sur le PACS (DICOM KOS, un document par titre)"
                    })
                    disabled=move || !writable || busy.get() || !key_images.has_unsaved()
                    on:click=move |_| on_save.run(())
                >
                    {move || tr(if saving.get() { "Envoi…" } else { "Enregistrer les images clés" })}
                </button>
                {on_download.map(|download| view! {
                    <button
                        data-testid="download-ko"
                        title=move || tr("Télécharge les mêmes documents KOS, un fichier .dcm par titre")
                        disabled=move || busy.get() || key_images.is_empty()
                        on:click=move |_| download.run(())
                    >
                        {move || tr("Télécharger")}
                    </button>
                })}
            </div>
            <StatusMessage status=status testid="ko-status" />
        </section>
    }
}
