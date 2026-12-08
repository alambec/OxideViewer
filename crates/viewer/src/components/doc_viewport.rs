//! Grid cell showing an encapsulated document (modality `DOC`): a bar
//! (title, page navigation, zoom, instance selector, download) over the
//! document. A PDF's pages are stacked as in a reader, each drawn into a
//! canvas by the PDF worker (`pdf_worker`) when it comes near the view, and
//! forgotten when it goes far (a long PDF never holds all its pixels); a
//! zoom keeps the page being read in place. Other documents (CDA, 3D
//! models) are described, their text shown when they are text, and can be
//! saved when downloads are allowed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::document::{DocumentKind, EncapsulatedDocument};
use oxideviewer_core::sr::view::{format_date, format_time};
use send_wrapper::SendWrapper;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement, ResizeObserver, WheelEvent};

use crate::components::icons::{download_icon, fit_page_icon, fit_width_icon};
use crate::components::viewport::device_pixel_ratio;
use crate::documents::{
    DocSeries, DocViewState, PAGE_GAP, Zoom, css_scale, current_page, download_mime, download_name,
    needs_redraw, next_zoom, page_layout, visible_pages, zoom_percent,
};
use crate::download::{DownloadFile, save};
use crate::i18n::{tr, trf};
use crate::sr_documents::instance_labels;

/// Name of a kind of document, in the interface language.
fn kind_name(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Pdf => tr("Document PDF"),
        DocumentKind::Cda => tr("Document CDA (HL7)"),
        DocumentKind::Stl => tr("Modèle 3D STL"),
        DocumentKind::Obj => tr("Modèle 3D OBJ"),
        DocumentKind::Mtl => tr("Matériaux 3D MTL"),
        DocumentKind::Other => tr("Document"),
    }
}

/// Whether a kind of document is text, shown as such.
fn is_text(kind: DocumentKind) -> bool {
    matches!(
        kind,
        DocumentKind::Cda | DocumentKind::Obj | DocumentKind::Mtl
    )
}

/// Date and time of a document, as shown in its bar.
fn when(doc: &EncapsulatedDocument) -> String {
    [
        doc.content_date.as_deref().map(format_date),
        doc.content_time.as_deref().map(format_time),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

/// Saves the document on the user's computer.
fn download(doc: &EncapsulatedDocument, series_description: &str) {
    let file = DownloadFile {
        name: download_name(doc, series_description),
        mime: download_mime(doc.kind),
        data: doc.data.clone(),
    };
    leptos::task::spawn_local(async move {
        if let Err(e) = save(vec![file]).await {
            leptos::logging::warn!("document non enregistré : {e}");
        }
    });
}

/// Canvas of page `page` (0-based) in the content.
fn page_canvas(content: &web_sys::HtmlDivElement, page: usize) -> Option<HtmlCanvasElement> {
    content
        .query_selector(&format!("canvas[data-page-index=\"{page}\"]"))
        .ok()
        .flatten()?
        .dyn_into()
        .ok()
}

/// Empties a canvas: its pixels are freed.
fn clear_canvas(canvas: &HtmlCanvasElement) {
    canvas.set_width(0);
    canvas.set_height(0);
}

#[component]
pub fn DocViewport(
    series: DocSeries,
    /// Series description, the file name when the document has no title.
    series_description: String,
    index: usize,
    state: RwSignal<DocViewState>,
    /// The document can be saved as a file (`allowDownload`).
    allow_download: bool,
) -> impl IntoView {
    let instances = series.instances();
    let selected = series.selected();
    let document = series.document();
    let pdf = series.pdf();
    let content_ref = NodeRef::<html::Div>::new();
    // Size of the content in CSS pixels, and its scroll.
    let view_size = RwSignal::new((0.0f32, 0.0f32));
    let scroll_top = RwSignal::new(0.0f32);
    // Pages drawn (device pixels per point), pages that could not be.
    let drawn = RwSignal::new(HashMap::<usize, f32>::new());
    let failed = RwSignal::new(HashSet::<usize>::new());
    let busy = RwSignal::new(false);
    let renderer = RwSignal::new("");

    // The content's size, kept by a ResizeObserver.
    let observer = StoredValue::new(None::<SendWrapper<(ResizeObserver, Closure<dyn FnMut()>)>>);
    Effect::new(move |_| {
        let Some(content) = content_ref.get() else {
            return;
        };
        if observer.with_value(Option::is_some) {
            return;
        }
        let target = content.clone();
        let callback = Closure::<dyn FnMut()>::new(move || {
            let size = (target.client_width() as f32, target.client_height() as f32);
            if size != view_size.get_untracked() {
                view_size.set(size);
            }
        });
        if let Ok(resize) = ResizeObserver::new(callback.as_ref().unchecked_ref()) {
            resize.observe(&content);
            observer.set_value(Some(SendWrapper::new((resize, callback))));
        }
    });
    on_cleanup(move || {
        observer.try_with_value(|o| {
            if let Some(o) = o {
                o.0.disconnect();
            }
        });
    });

    let pages = Memo::new(move |_| {
        pdf.with(|p| match p {
            Some(Ok(open)) => Some(open.layout.pages.clone()),
            _ => None,
        })
    });
    let pdf_sop = Memo::new(move |_| {
        pdf.with(|p| match p {
            Some(Ok(open)) => Some(open.sop_uid.clone()),
            _ => None,
        })
    });
    // Another PDF: nothing drawn yet, back to its top.
    Effect::new(move |_| {
        pdf_sop.track();
        drawn.set(HashMap::new());
        failed.set(HashSet::new());
        if let Some(content) = content_ref.get_untracked() {
            content.set_scroll_top(0);
        }
        scroll_top.set(0.0);
    });
    let zoom = Memo::new(move |_| state.with(|s| s.zoom));
    let scale = Memo::new(move |_| {
        let (w, h) = view_size.get();
        pages.with(|p| css_scale(zoom.get(), p.as_deref().unwrap_or(&[]), w, h))
    });
    let layout =
        Memo::new(move |_| pages.with(|p| page_layout(p.as_deref().unwrap_or(&[]), scale.get())));
    let current = Memo::new(move |_| {
        let (_, h) = view_size.get();
        layout.with(|(boxes, total)| current_page(boxes, scroll_top.get(), h, *total))
    });

    // Draws the next page that needs it, one at a time: the page read
    // first, then the others in view, then those within half a view; pages
    // far from the view are forgotten.
    Effect::new(move |_| {
        let Some(Ok(open)) = pdf.get() else {
            return;
        };
        let (_, height) = view_size.get();
        if height <= 0.0 || busy.get() {
            return;
        }
        let Some(content) = content_ref.get() else {
            return;
        };
        let device_scale = scale.get() * device_pixel_ratio() as f32;
        let (boxes, _) = layout.get();
        let Some((first, last)) = visible_pages(&boxes, scroll_top.get(), height, height * 0.5)
        else {
            return;
        };
        let keep = first.saturating_sub(3)..=last + 3;
        let far: Vec<usize> =
            drawn.with(|d| d.keys().copied().filter(|k| !keep.contains(k)).collect());
        if !far.is_empty() {
            for &k in &far {
                if let Some(canvas) = page_canvas(&content, k) {
                    clear_canvas(&canvas);
                }
            }
            drawn.update(|d| d.retain(|k, _| !far.contains(k)));
            return;
        }
        let next = std::iter::once(current.get())
            .chain(first..=last)
            .filter(|k| (first..=last).contains(k))
            .find(|k| {
                !failed.with(|f| f.contains(k))
                    && drawn.with(|d| needs_redraw(d.get(k).copied(), device_scale))
            });
        let Some(page) = next else {
            return;
        };
        busy.set(true);
        let sop = open.sop_uid.clone();
        let doc = open.doc();
        leptos::task::spawn_local(async move {
            let result = doc.render(page, device_scale).await;
            drop(doc);
            // The same PDF still shown.
            if pdf_sop.try_get_untracked().flatten().as_deref() == Some(sop.as_str()) {
                match result {
                    Ok(image) => {
                        let painted = content_ref.get_untracked().and_then(|content| {
                            let canvas = page_canvas(&content, page)?;
                            canvas.set_width(image.width);
                            canvas.set_height(image.height);
                            let ctx: CanvasRenderingContext2d =
                                canvas.get_context("2d").ok()??.dyn_into().ok()?;
                            ctx.put_image_data(&image.image_data()?, 0.0, 0.0).ok()
                        });
                        if painted.is_some() {
                            drawn.try_update(|d| d.insert(page, device_scale));
                        } else {
                            failed.try_update(|f| f.insert(page));
                        }
                        renderer.try_set(crate::pdf_worker::renderer_in_use());
                    }
                    Err(e) => {
                        leptos::logging::warn!("page {} du PDF non rendue : {e}", page + 1);
                        failed.try_update(|f| f.insert(page));
                    }
                }
            }
            busy.try_set(false);
        });
    });

    // Scrolls to page `page` (0-based).
    let go_to_page = move |page: usize| {
        let Some(content) = content_ref.get_untracked() else {
            return;
        };
        let top = layout.with_untracked(|(boxes, _)| boxes.get(page).map(|b| b.0));
        if let Some(top) = top {
            content.set_scroll_top((top - PAGE_GAP / 2.0).max(0.0).round() as i32);
        }
    };
    // A new zoom, keeping the point read (the first third of the view) on
    // the same place of the same page.
    let set_zoom = move |zoom: Zoom| {
        let (_, height) = view_size.get_untracked();
        let line = scroll_top.get_untracked() + height / 3.0;
        let anchor = layout.with_untracked(|(boxes, _)| {
            let page = current.get_untracked();
            boxes
                .get(page)
                .map(|(top, h)| (page, ((line - top) / h.max(1.0)).clamp(0.0, 1.0)))
        });
        state.update(|s| s.zoom = zoom);
        let Some((page, fraction)) = anchor else {
            return;
        };
        request_animation_frame(move || {
            let Some(content) = content_ref.get_untracked() else {
                return;
            };
            let top = layout
                .with_untracked(|(boxes, _)| boxes.get(page).map(|(top, h)| top + fraction * h));
            if let Some(top) = top {
                let (_, height) = view_size.get_untracked();
                content.set_scroll_top((top - height / 3.0).max(0.0).round() as i32);
            }
        });
    };
    let zoom_by = move |up: bool| {
        let percent = zoom_percent(scale.get_untracked()) as f32;
        set_zoom(Zoom::Percent(next_zoom(percent, up)));
    };
    let on_wheel = move |ev: WheelEvent| {
        if !(ev.ctrl_key() || ev.meta_key()) || pages.with_untracked(Option::is_none) {
            return;
        }
        ev.prevent_default();
        if ev.delta_y() != 0.0 {
            zoom_by(ev.delta_y() < 0.0);
        }
    };

    let page_count = move || pages.with(|p| p.as_ref().map_or(0, Vec::len));
    let pdf_controls = move || {
        pages.with(Option::is_some).then(|| {
            view! {
                <div class="doc-nav" data-testid="doc-nav">
                    <button
                        class="doc-icon-button"
                        data-testid="doc-prev-page"
                        title=move || tr("Page précédente")
                        aria-label=move || tr("Page précédente")
                        disabled=move || current.get() == 0
                        on:click=move |_| go_to_page(current.get_untracked().saturating_sub(1))
                    >
                        "‹"
                    </button>
                    <span class="doc-page-number" data-testid="doc-page-number">
                        {move || {
                            trf(
                                "Page {n} / {total}",
                                &[("n", (current.get() + 1).to_string()), ("total", page_count().to_string())],
                            )
                        }}
                    </span>
                    <button
                        class="doc-icon-button"
                        data-testid="doc-next-page"
                        title=move || tr("Page suivante")
                        aria-label=move || tr("Page suivante")
                        disabled=move || { current.get() + 1 >= page_count() }
                        on:click=move |_| go_to_page(current.get_untracked() + 1)
                    >
                        "›"
                    </button>
                </div>
                <div class="doc-zoom" data-testid="doc-zoom">
                    <button
                        class="doc-icon-button"
                        data-testid="doc-zoom-out"
                        title=move || tr("Zoom arrière")
                        aria-label=move || tr("Zoom arrière")
                        on:click=move |_| zoom_by(false)
                    >
                        "−"
                    </button>
                    <span class="doc-zoom-value" data-testid="doc-zoom-value">
                        {move || format!("{} %", zoom_percent(scale.get()))}
                    </span>
                    <button
                        class="doc-icon-button"
                        data-testid="doc-zoom-in"
                        title=move || tr("Zoom avant")
                        aria-label=move || tr("Zoom avant")
                        on:click=move |_| zoom_by(true)
                    >
                        "+"
                    </button>
                    <button
                        class="doc-fit"
                        data-testid="doc-fit-width"
                        class:active=move || zoom.get() == Zoom::FitWidth
                        aria-pressed=move || (zoom.get() == Zoom::FitWidth).to_string()
                        title=move || tr("Ajuster à la largeur")
                        aria-label=move || tr("Ajuster à la largeur")
                        on:click=move |_| set_zoom(Zoom::FitWidth)
                    >
                        {fit_width_icon()}
                    </button>
                    <button
                        class="doc-fit"
                        data-testid="doc-fit-page"
                        class:active=move || zoom.get() == Zoom::FitPage
                        aria-pressed=move || (zoom.get() == Zoom::FitPage).to_string()
                        title=move || tr("Page entière")
                        aria-label=move || tr("Page entière")
                        on:click=move |_| set_zoom(Zoom::FitPage)
                    >
                        {fit_page_icon()}
                    </button>
                </div>
            }
        })
    };
    // Only when the series holds several instances, newest first.
    let instance_select = move || {
        let list = match instances.get() {
            Some(Ok(list)) if list.len() > 1 => list,
            _ => return None,
        };
        let labels = instance_labels(&list);
        let options = list
            .into_iter()
            .zip(labels)
            .map(|(instance, label)| {
                let sop = instance.sop_uid.clone();
                view! {
                    <option
                        value=instance.sop_uid
                        prop:selected=move || selected.with(|s| s.as_deref() == Some(sop.as_str()))
                    >
                        {label}
                    </option>
                }
            })
            .collect_view();
        Some(view! {
            <select
                class="doc-instance-select"
                data-testid="doc-instance-select"
                title=tr("Instance du document")
                on:change=move |ev| selected.set(Some(event_target_value(&ev)))
            >
                {options}
            </select>
        })
    };
    let download_button = {
        let series_description = series_description.clone();
        move || {
            if !allow_download {
                return None;
            }
            let Some(Ok(doc)) = document.get() else {
                return None;
            };
            let description = series_description.clone();
            Some(view! {
                <button
                    class="doc-download"
                    data-testid="doc-download"
                    title=move || tr("Enregistrer le document sur cet ordinateur")
                    on:click=move |_| download(&doc, &description)
                >
                    {download_icon()}
                    <span>{move || tr("Télécharger")}</span>
                </button>
            })
        }
    };
    let title = {
        let series_description = series_description.clone();
        move || match document.get() {
            Some(Ok(doc)) => doc
                .display_title()
                .map(str::to_owned)
                .or_else(|| pdf.with(|p| p.as_ref()?.as_ref().ok()?.layout.title.clone()))
                .unwrap_or_else(|| {
                    if series_description.trim().is_empty() {
                        kind_name(doc.kind).to_owned()
                    } else {
                        series_description.clone()
                    }
                }),
            _ => series_description.clone(),
        }
    };
    let meta = move || match document.get() {
        Some(Ok(doc)) => {
            let mut parts = vec![kind_name(doc.kind).to_owned()];
            let when = when(&doc);
            if !when.is_empty() {
                parts.push(when);
            }
            parts.join(" · ")
        }
        _ => String::new(),
    };

    // The pages of a PDF, each a sheet sized at the zoom with its canvas.
    let pdf_pages = move || {
        let count = page_count();
        (0..count)
            .map(|k| {
                let size = move || {
                    let width = pages.with(|p| {
                        p.as_ref()
                            .and_then(|p| p.get(k))
                            .map_or(0.0, |p| (p.width * scale.get()).round())
                    });
                    let height = layout.with(|(boxes, _)| boxes.get(k).map_or(0.0, |b| b.1));
                    (width, height)
                };
                view! {
                    <div
                        class="doc-page"
                        data-testid="doc-page"
                        data-page=(k + 1).to_string()
                        data-drawn=move || drawn.with(|d| d.contains_key(&k)).to_string()
                        data-failed=move || failed.with(|f| f.contains(&k)).to_string()
                        style:width=move || format!("{}px", size().0)
                        style:height=move || format!("{}px", size().1)
                    >
                        <canvas data-page-index=k.to_string()></canvas>
                        {move || {
                            failed
                                .with(|f| f.contains(&k))
                                .then(|| view! { <span class="doc-page-state error">{tr("Page illisible")}</span> })
                        }}
                    </div>
                }
            })
            .collect_view()
    };
    // What the content shows for a document that is not a PDF.
    let other_view = move |doc: Arc<EncapsulatedDocument>| {
        let text = is_text(doc.kind).then(|| String::from_utf8_lossy(&doc.data).into_owned());
        let mime = if doc.mime_type.trim().is_empty() {
            String::new()
        } else {
            format!(" ({})", doc.mime_type.trim())
        };
        view! {
            <div class="doc-other" data-testid="doc-unsupported" data-kind=doc.kind.extension()>
                <p class="doc-other-kind">{kind_name(doc.kind)}{mime}</p>
                <p class="doc-state">
                    {if text.is_some() {
                        tr("Ce document ne se met pas en page ici : en voici le texte.")
                    } else {
                        tr("Ce type de document ne s'affiche pas dans la visionneuse.")
                    }}
                </p>
                {text.map(|t| view! { <pre class="doc-text" data-testid="doc-text">{t}</pre> })}
            </div>
        }
    };
    let body = move || {
        if let Some(Err(e)) = instances.get() {
            return view! {
                <p class="doc-state error" data-testid="doc-error">
                    {trf("Document illisible : {e}", &[("e", e)])}
                </p>
            }
            .into_any();
        }
        match document.get() {
            None => view! { <p class="doc-state" data-testid="doc-loading">{tr("Chargement du document…")}</p> }
                .into_any(),
            Some(Err(e)) => view! {
                <p class="doc-state error" data-testid="doc-error">
                    {trf("Document illisible : {e}", &[("e", e)])}
                </p>
            }
            .into_any(),
            Some(Ok(doc)) if doc.kind == DocumentKind::Pdf => match pdf.get() {
                None => view! { <p class="doc-state" data-testid="doc-loading">{tr("Ouverture du PDF…")}</p> }
                    .into_any(),
                Some(Err(e)) => view! {
                    <p class="doc-state error" data-testid="doc-error">
                        {trf("PDF non affiché : {e}", &[("e", e)])}
                    </p>
                }
                .into_any(),
                Some(Ok(_)) => view! { <div class="doc-pages">{pdf_pages}</div> }.into_any(),
            },
            Some(Ok(doc)) => other_view(doc).into_any(),
        }
    };

    view! {
        <div
            class="doc-viewport"
            data-testid=format!("doc-viewport-{index}")
            data-kind=move || match document.get() {
                Some(Ok(doc)) => doc.kind.extension(),
                _ => "",
            }
            data-pages=move || page_count().to_string()
            data-page=move || (current.get() + 1).to_string()
            data-zoom=move || zoom_percent(scale.get()).to_string()
            data-drawn=move || drawn.with(HashMap::len).to_string()
            data-renderer=move || renderer.get()
        >
            <div class="doc-bar">
                <div class="doc-heading">
                    <span class="doc-title" data-testid="doc-title" title=title.clone()>{title.clone()}</span>
                    <span class="doc-meta" data-testid="doc-meta">{meta}</span>
                </div>
                {pdf_controls}
                {instance_select}
                {download_button}
            </div>
            <div
                class="doc-content"
                data-testid="doc-content"
                node_ref=content_ref
                on:scroll=move |ev| {
                    let el: web_sys::HtmlElement = event_target(&ev);
                    scroll_top.set(el.scroll_top() as f32);
                }
                on:wheel=on_wheel
            >
                {body}
            </div>
        </div>
    }
}
