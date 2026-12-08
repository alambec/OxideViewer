//! Modal listing the DICOM attributes of one instance of a series, sequences
//! expanded, with a search field and buttons to step through the series'
//! instances. Opened from the button at the bottom left of each series
//! thumbnail.

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::tags::{TagRow, filter_rows, tag_rows};
use oxideviewer_dicomweb::DicomWebClient;

use crate::components::copy_button::CopyButton;
use crate::data::series_stack;
use crate::i18n::{tr, trf};

/// A cell's text followed by a button copying it (none for an empty text).
fn copyable(text: String, testid: &'static str) -> impl IntoView {
    let button = (!text.is_empty()).then(|| {
        let copied = text.clone();
        view! { <CopyButton text=Signal::stored(copied) testid=testid /> }
    });
    view! {
        <span class="copyable">
            <span class="copyable-text">{text}</span>
            {button}
        </span>
    }
}

/// Instances of a series: its stack, shared with the thumbnail and the
/// viewports, or, for a series without images (SR, PR, RTSTRUCT…), its
/// metadata.
#[derive(Clone)]
enum SeriesInstances {
    /// The stack and, when it set localizers apart, those localizers
    /// followed by its instances (`None`: its instances alone).
    Stack(Arc<ImageStack>, Option<Arc<Vec<InstanceMeta>>>),
    Metadata(Arc<Vec<InstanceMeta>>),
}

impl SeriesInstances {
    /// The stack's instances, after the localizers it set apart: their
    /// tags stay browsable though no viewport shows them.
    fn of_stack(stack: Arc<ImageStack>) -> SeriesInstances {
        let all = (!stack.localizers.is_empty()).then(|| {
            Arc::new(
                stack
                    .localizers
                    .iter()
                    .chain(&stack.instances)
                    .cloned()
                    .collect(),
            )
        });
        SeriesInstances::Stack(stack, all)
    }

    fn list(&self) -> &[InstanceMeta] {
        match self {
            SeriesInstances::Stack(_, Some(all)) => all,
            SeriesInstances::Stack(stack, None) => &stack.instances,
            SeriesInstances::Metadata(list) => list,
        }
    }

    /// The instance of `sop_uid`, else the one the thumbnail shows (middle
    /// frame), else the first.
    fn initial(&self, sop_uid: Option<&str>) -> usize {
        let list = self.list();
        if let Some(i) = sop_uid.and_then(|uid| list.iter().position(|m| m.sop_instance_uid == uid))
        {
            return i;
        }
        match self {
            SeriesInstances::Stack(stack, _) => {
                stack.localizers.len() + stack.frames.get(stack.len() / 2).map_or(0, |f| f.instance)
            }
            SeriesInstances::Metadata(_) => 0,
        }
    }
}

/// The series' instances: the stack of `series_stack` (no new request when
/// a thumbnail or a viewport asked for it), or the metadata of a series
/// without pixel data, which the stack leaves out.
async fn series_instances(
    client: DicomWebClient,
    study_uid: String,
    series_uid: String,
) -> Result<SeriesInstances, String> {
    let stack = series_stack(&client, &study_uid, &series_uid).await?;
    if !stack.instances.is_empty() {
        return Ok(SeriesInstances::of_stack(stack));
    }
    let list = client
        .series_metadata(&study_uid, &series_uid)
        .await
        .map_err(|e| e.to_string())?;
    Ok(SeriesInstances::Metadata(Arc::new(list)))
}

#[component]
pub fn TagBrowser(
    study_uid: String,
    series_uid: String,
    /// Shown in the title: the series' number and description.
    caption: String,
    /// SOP Instance UID of the instance shown first (the image displayed in
    /// a viewport); otherwise the thumbnail's.
    start: Option<String>,
    on_close: Callback<()>,
) -> impl IntoView {
    let client = expect_context::<DicomWebClient>();
    let instances = LocalResource::new(move || {
        series_instances(client.clone(), study_uid.clone(), series_uid.clone())
    });
    // Instance chosen with the arrows; `None` until the instances arrive.
    let chosen = RwSignal::new(None::<usize>);
    let start = StoredValue::new(start);
    let loaded = move || instances.get().and_then(Result::ok);
    let count = move || loaded().map_or(0, |list| list.list().len());
    let current = move || {
        let list = loaded()?;
        let n = list.list().len();
        (n > 0).then(|| {
            chosen
                .get()
                .unwrap_or_else(|| start.with_value(|uid| list.initial(uid.as_deref())))
                .min(n - 1)
        })
    };
    let rows = Memo::new(move |_| {
        let list = loaded()?;
        let i = current()?;
        Some(tag_rows(&list.list()[i].raw))
    });
    let query = RwSignal::new(String::new());
    let shown = Memo::new(move |_| {
        rows.with(|rows| {
            let rows = rows.as_deref().unwrap_or_default();
            query.with(|q| {
                filter_rows(rows, q)
                    .into_iter()
                    .cloned()
                    .collect::<Vec<TagRow>>()
            })
        })
    });
    let total = move || rows.with(|r| r.as_ref().map_or(0, Vec::len));
    let step = move |delta: isize| {
        if let Some(i) = current() {
            let last = count().saturating_sub(1);
            chosen.set(Some(i.saturating_add_signed(delta).min(last)));
        }
    };
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" {
            on_close.run(());
        }
    });
    on_cleanup(move || keys.remove());
    // Arrows to step through the instances, when there are several.
    let navigation = move || {
        let n = count();
        let i = current()?;
        let (at_start, at_end) = (i == 0, i + 1 >= n);
        (n > 1).then(|| {
            view! {
                <div class="tag-instance-nav">
                    <button
                        class="icon"
                        data-testid="tag-instance-prev"
                        title=move || tr("Instance précédente")
                        aria-label=move || tr("Instance précédente")
                        disabled=at_start
                        on:click=move |_| step(-1)
                    >
                        "‹"
                    </button>
                    <button
                        class="icon"
                        data-testid="tag-instance-next"
                        title=move || tr("Instance suivante")
                        aria-label=move || tr("Instance suivante")
                        disabled=at_end
                        on:click=move |_| step(1)
                    >
                        "›"
                    </button>
                </div>
            }
        })
    };
    let status = move || match instances.get() {
        None => Some(tr("Chargement des métadonnées…").to_string()),
        Some(Err(e)) => Some(format!("{} : {e}", tr("Métadonnées indisponibles"))),
        Some(Ok(list)) if list.list().is_empty() => Some(tr("Aucune instance").to_string()),
        Some(Ok(_)) => None,
    };
    view! {
        <div class="modal-backdrop" on:click=move |_| on_close.run(())>
            <div
                class="modal tag-browser"
                role="dialog"
                aria-modal="true"
                aria-label=move || tr("Tags DICOM")
                data-testid="tag-browser"
                on:click=|ev| ev.stop_propagation()
            >
                <div class="tag-browser-header">
                    <h3>{move || tr("Tags DICOM")} " · " {caption}</h3>
                    <button class="icon" data-testid="tag-browser-close" title=move || tr("Fermer") on:click=move |_| on_close.run(())>
                        "✕"
                    </button>
                </div>
                <div class="tag-instance">
                    <span data-testid="tag-instance">
                        {move || {
                            current()
                                .map(|i| {
                                    trf(
                                        "Instance {n} / {total}",
                                        &[("n", (i + 1).to_string()), ("total", count().to_string())],
                                    )
                                })
                        }}
                    </span>
                    {navigation}
                </div>
                {move || status().map(|text| view! { <p class="hint" data-testid="tag-status">{text}</p> })}
                <input
                    type="search"
                    data-testid="tag-search"
                    placeholder=move || tr("Rechercher un tag, un nom ou une valeur")
                    prop:value=move || query.get()
                    on:input=move |ev| query.set(event_target_value(&ev))
                />
                <p class="hint" data-testid="tag-count">
                    {move || trf("{n} / {total} attribut(s)", &[("n", shown.with(Vec::len).to_string()), ("total", total().to_string())])}
                </p>
                <div class="tag-table-wrap">
                    <table class="tag-table">
                        <thead>
                            <tr>
                                <th>{move || tr("Tag")}</th>
                                <th>"VR"</th>
                                <th>{move || tr("Nom")}</th>
                                <th>{move || tr("Valeur")}</th>
                            </tr>
                        </thead>
                        <tbody>
                            {move || {
                                shown
                                    .get()
                                    .into_iter()
                                    .map(|row| {
                                        let indent = format!("padding-left: {}px", 6 + row.depth * 14);
                                        let item = row.vr.is_empty();
                                        view! {
                                            <tr data-testid="tag-row" class:item=item>
                                                <td class="tag" style=indent>{row.tag}</td>
                                                <td>{row.vr}</td>
                                                <td>{copyable(row.name, "tag-copy-name")}</td>
                                                <td class="value">{copyable(row.value, "tag-copy-value")}</td>
                                            </tr>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </tbody>
                    </table>
                </div>
            </div>
        </div>
    }
}
