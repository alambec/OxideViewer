//! Grid cell showing a structured report: a bar (table of contents toggle,
//! Document / Tree tabs, instance selector) over a collapsible table of
//! contents and the report, read as a document (title, status badges,
//! sections, paragraphs, fields, links to images; no UID shown) or as its raw
//! content tree (every node, UIDs included).

use std::collections::HashSet;
use std::sync::Arc;

use dicom_dictionary_std::uids;
use leptos::prelude::*;
use oxideviewer_core::sr::SrDocument;
use oxideviewer_core::sr::view::{
    Block, DocumentView, LinkTarget, NodeId, TreeNode, document_view,
};

use crate::components::copy_button::CopyButton;
use crate::i18n::{tr, trf};
use crate::sr_documents::{SrSeries, instance_labels, meta_parts};
use crate::sr_links::{LinkClick, LinkState};

/// Asks the workspace whether a link of a report can be followed (`None`:
/// links of that kind are not followed, shown as is).
pub type LinkStateOf = Callback<(Arc<SrDocument>, LinkTarget), Option<LinkState>>;

/// Tab of a report cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SrTab {
    #[default]
    Document,
    Tree,
}

/// State of a report cell, kept by the workspace across layout changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SrViewState {
    pub tab: SrTab,
    pub toc_open: bool,
}

impl Default for SrViewState {
    fn default() -> Self {
        SrViewState {
            tab: SrTab::Document,
            toc_open: true,
        }
    }
}

/// Name of a SCOORD graphic type, in the interface language.
fn shape_name(graphic_type: &str) -> String {
    let name = match graphic_type.trim().to_ascii_uppercase().as_str() {
        "POINT" => tr("point"),
        "MULTIPOINT" => tr("points"),
        "POLYLINE" => tr("polyligne"),
        "POLYGON" => tr("polygone"),
        "CIRCLE" => tr("cercle"),
        "ELLIPSE" => tr("ellipse"),
        _ => tr("forme"),
    };
    name.to_owned()
}

/// What a link points to, without any UID.
fn link_kind(target: &LinkTarget) -> String {
    match target {
        LinkTarget::Image {
            region: Some(region),
            ..
        } => trf(
            "Région ({shape})",
            &[("shape", shape_name(&region.graphic_type))],
        ),
        LinkTarget::Image { .. } => tr("Image").to_owned(),
        LinkTarget::Segment { segment, .. } => trf("Segment {n}", &[("n", segment.to_string())]),
        LinkTarget::World { .. } => tr("Point 3D").to_owned(),
    }
}

/// Why a link to `target` cannot be followed, if it cannot.
fn link_hint(state: Option<&LinkState>, target: &LinkTarget) -> Option<&'static str> {
    match state? {
        LinkState::Ready { .. } => None,
        LinkState::OutsideStudy => Some(tr("Référence hors de l'étude")),
        LinkState::NotFound if matches!(target, LinkTarget::Segment { .. }) => {
            Some(tr("Segmentation introuvable dans l'étude"))
        }
        LinkState::NotFound => Some(tr("Image introuvable dans l'étude")),
    }
}

/// What a report's blocks need to render their links.
#[derive(Clone)]
struct Links {
    report: Arc<SrDocument>,
    state_of: LinkStateOf,
    on_link: Callback<LinkClick>,
}

/// Kind of a referenced composite object, from its SOP class.
fn composite_kind(sop_class_uid: &str) -> &'static str {
    match sop_class_uid {
        uids::SEGMENTATION_STORAGE => tr("Segmentation"),
        uids::MICROSCOPY_BULK_SIMPLE_ANNOTATIONS_STORAGE => tr("Annotations"),
        uids::BASIC_TEXT_SR_STORAGE
        | uids::ENHANCED_SR_STORAGE
        | uids::COMPREHENSIVE_SR_STORAGE
        | uids::COMPREHENSIVE3_DSR_STORAGE => tr("Rapport structuré"),
        _ => tr("Objet DICOM"),
    }
}

fn heading(level: u8, id: String, text: String) -> AnyView {
    let level_attr = level.to_string();
    match level {
        0 | 1 => view! { <h2 class="sr-heading" data-testid="sr-heading" data-level=level_attr data-node=id>{text}</h2> }.into_any(),
        2 => view! { <h3 class="sr-heading" data-testid="sr-heading" data-level=level_attr data-node=id>{text}</h3> }.into_any(),
        3 => view! { <h4 class="sr-heading" data-testid="sr-heading" data-level=level_attr data-node=id>{text}</h4> }.into_any(),
        4 => view! { <h5 class="sr-heading" data-testid="sr-heading" data-level=level_attr data-node=id>{text}</h5> }.into_any(),
        _ => view! { <h6 class="sr-heading" data-testid="sr-heading" data-level=level_attr data-node=id>{text}</h6> }.into_any(),
    }
}

fn block_view(block: Block, links: &Links, go_to: Callback<NodeId>) -> AnyView {
    match block {
        Block::Heading { id, level, text } => heading(level, id.to_string(), text),
        Block::Paragraph { id, label, text } => {
            let copied = text.clone();
            view! {
                <div class="sr-paragraph" data-testid="sr-paragraph" data-node=id.to_string()>
                    {label.map(|l| view! { <div class="sr-paragraph-label">{l}</div> })}
                    <div class="sr-copyable">
                        <p>{text}</p>
                        <CopyButton text=Signal::stored(copied) testid="sr-copy" />
                    </div>
                </div>
            }
            .into_any()
        }
        Block::Field { id, label, value } => {
            let copied = value.clone();
            view! {
                <div class="sr-field" data-testid="sr-field" data-node=id.to_string()>
                    <span class="sr-field-label">{label}</span>
                    <span class="sr-copyable">
                        <span class="sr-field-value">{value}</span>
                        <CopyButton text=Signal::stored(copied) testid="sr-copy" />
                    </span>
                </div>
            }
            .into_any()
        }
        Block::Json { id, label, text } => {
            let copied = text.clone();
            view! {
                <div class="sr-paragraph sr-json" data-testid="sr-json" data-node=id.to_string()>
                    {label.map(|l| view! { <div class="sr-paragraph-label">{l}</div> })}
                    <div class="sr-copyable">
                        <pre>{text}</pre>
                        <CopyButton text=Signal::stored(copied) testid="sr-copy" />
                    </div>
                </div>
            }
            .into_any()
        }
        Block::Context { id, items } => {
            let text = items
                .into_iter()
                .map(|(label, value)| {
                    if label.is_empty() {
                        value
                    } else {
                        format!("{label} : {value}")
                    }
                })
                .collect::<Vec<_>>()
                .join(" · ");
            view! { <div class="sr-context" data-testid="sr-context" data-node=id.to_string()>{text}</div> }
                .into_any()
        }
        Block::Link { id, label, target } => {
            let text = label.unwrap_or_else(|| link_kind(&target));
            let node = id.to_string();
            // Tracks the series of the study and those loaded since.
            let state = {
                let (report, target, state_of) =
                    (links.report.clone(), target.clone(), links.state_of);
                Memo::new(move |_| state_of.run((report.clone(), target.clone())))
            };
            let disabled = {
                let target = target.clone();
                Memo::new(move |_| state.with(|s| link_hint(s.as_ref(), &target).is_some()))
            };
            let title = {
                let target = target.clone();
                move || {
                    state
                        .with(|s| link_hint(s.as_ref(), &target))
                        .map_or_else(|| link_kind(&target), str::to_owned)
                }
            };
            let on_link = links.on_link;
            view! {
                <div class="sr-link-row" data-node=node>
                    <button
                        class="sr-link"
                        data-testid="sr-link"
                        data-disabled=move || disabled.get().to_string()
                        aria-disabled=move || disabled.get().to_string()
                        title=title
                        on:click=move |_| {
                            if let Some(LinkState::Ready { series_uid }) = state.get_untracked() {
                                on_link.run(LinkClick {
                                    node: id.clone(),
                                    target: target.clone(),
                                    series_uid,
                                });
                            }
                        }
                    >
                        "↗ " {text}
                    </button>
                </div>
            }
            .into_any()
        }
        Block::Composite {
            id,
            label,
            sop_class_uid,
        } => {
            let kind = composite_kind(&sop_class_uid);
            view! {
                <div class="sr-composite" data-testid="sr-composite" data-node=id.to_string()>
                    {label.map(|l| view! { <span class="sr-field-label">{l}</span> })}
                    <span class="sr-composite-kind">{kind}</span>
                </div>
            }
            .into_any()
        }
        Block::SeeAlso { id, target } => {
            let text = trf("voir {id}", &[("id", target.to_string())]);
            view! {
                <div class="sr-see-also" data-testid="sr-see-also" data-node=id.to_string()>
                    <button class="sr-see-also-link" on:click=move |_| go_to.run(target.clone())>
                        {text}
                    </button>
                </div>
            }
            .into_any()
        }
    }
}

/// The Document tab: header, then the blocks. Built inside a reactive
/// closure: the `tr` calls track the interface language.
fn document_tab(view: Arc<DocumentView>, links: Links, go_to: Callback<NodeId>) -> AnyView {
    let title = if view.title.trim().is_empty() {
        tr("Rapport structuré").to_owned()
    } else {
        view.title.clone()
    };
    let completed = view.header.completed;
    let verified = view.header.verified;
    let badges = move || {
        let mut badges = Vec::new();
        if let Some(verified) = verified {
            badges.push((
                verified,
                tr(if verified {
                    "Vérifié"
                } else {
                    "Non vérifié"
                }),
            ));
        }
        if let Some(completed) = completed {
            badges.push((completed, tr(if completed { "Complet" } else { "Partiel" })));
        }
        badges
            .into_iter()
            .map(|(ok, text)| {
                view! { <span class="sr-badge" class:pending=!ok data-testid="sr-badge">{text}</span> }
            })
            .collect_view()
    };
    let meta = meta_parts(&view).join(" · ");
    let blocks = view
        .blocks
        .iter()
        .cloned()
        .map(|b| block_view(b, &links, go_to))
        .collect_view();
    view! {
        <header class="sr-header">
            <h1 class="sr-title" data-testid="sr-title">{title}</h1>
            <div class="sr-header-line">
                {badges}
                <span class="sr-meta" data-testid="sr-meta">{meta}</span>
            </div>
        </header>
        <div class="sr-blocks">{blocks}</div>
    }
    .into_any()
}

/// A node of the Tree tab and its children: relationship, value type,
/// concept and value; foldable when it has children.
fn tree_node(
    node: &TreeNode,
    toggled: RwSignal<HashSet<NodeId>>,
    go_to: Callback<NodeId>,
) -> AnyView {
    let id = node.id.clone();
    let unfolded = {
        let id = id.clone();
        Memo::new(move |_| toggled.with(|t| is_unfolded(&id, t)))
    };
    let toggle = (!node.children.is_empty()).then(|| {
        let id = id.clone();
        view! {
            <button
                class="sr-tree-toggle"
                data-testid="sr-tree-toggle"
                aria-expanded=move || unfolded.get().to_string()
                title=move || tr(if unfolded.get() { "Replier" } else { "Déplier" })
                on:click=move |_| {
                    toggled.update(|t| {
                        if !t.remove(&id) {
                            t.insert(id.clone());
                        }
                    })
                }
            >
                {move || if unfolded.get() { "▾" } else { "▸" }}
            </button>
        }
    });
    // A reference to another node: a link to it.
    let value = match node.reference.clone() {
        Some(target) => view! {
            <button class="sr-tree-value sr-see-also-link" on:click=move |_| go_to.run(target.clone())>
                {node.value.clone()}
            </button>
        }
        .into_any(),
        None => view! { <span class="sr-tree-value">{node.value.clone()}</span> }.into_any(),
    };
    let children = (!node.children.is_empty()).then(|| {
        let children = node
            .children
            .iter()
            .map(|c| tree_node(c, toggled, go_to))
            .collect_view();
        view! { <div class="sr-tree-children" hidden=move || !unfolded.get()>{children}</div> }
    });
    view! {
        <div
            class="sr-tree-node"
            data-testid="sr-tree-node"
            data-node=id.to_string()
            data-value-type=node.value_type.clone()
        >
            <div class="sr-tree-row">
                {match toggle {
                    Some(toggle) => toggle.into_any(),
                    None => view! { <span class="sr-tree-leaf"></span> }.into_any(),
                }}
                <span class="sr-tree-relationship">{node.relationship}</span>
                <span class="sr-tree-type">{node.value_type.clone()}</span>
                <span class="sr-tree-concept">{node.concept.clone()}</span>
                {value}
            </div>
            {children}
        </div>
    }
    .into_any()
}

#[component]
pub fn SrViewport(
    series: SrSeries,
    /// UID of the SR series shown.
    series_uid: String,
    /// Cell index, for the `sr-viewport-{index}` test id.
    index: usize,
    state: RwSignal<SrViewState>,
    /// Whether each link can be followed, and to which series.
    link_state: LinkStateOf,
    /// A followable link to an image, a region, a segment or a 3D point was clicked.
    on_link: Callback<LinkClick>,
    /// « Charger les mesures »: loads the measurements, segment
    /// characterizations or slide zones the report holds (called with
    /// `series_uid`).
    on_load_measures: Callback<String>,
) -> impl IntoView {
    let instances = series.instances();
    let selected = series.selected();
    let document = series.document();
    let view = Memo::new(move |_| {
        if let Some(Err(e)) = instances.get() {
            return Some(Err(e));
        }
        document.get().map(|r| {
            r.map(|doc| {
                let view = Arc::new(document_view(&doc));
                (doc, view)
            })
        })
    });
    let tab = Memo::new(move |_| state.with(|s| s.tab));
    let toc_open = Memo::new(move |_| state.with(|s| s.toc_open));
    // Tree nodes folded or unfolded by hand; reset with each document.
    let toggled = RwSignal::new(HashSet::<NodeId>::new());
    Effect::new(move |_| {
        view.track();
        toggled.set(HashSet::new());
    });
    let content_ref = NodeRef::<leptos::html::Div>::new();
    // Scrolls to a node (in the tree, once its ancestors are unfolded), or to
    // its nearest ancestor shown in the tab.
    let go_to = Callback::new(move |id: NodeId| {
        if tab.get_untracked() == SrTab::Tree {
            let folded: Vec<NodeId> = toggled.with_untracked(|t| {
                ancestors(&id)
                    .into_iter()
                    .filter(|a| !is_unfolded(a, t))
                    .collect()
            });
            if !folded.is_empty() {
                toggled.update(|t| {
                    for a in folded {
                        if !t.remove(&a) {
                            t.insert(a);
                        }
                    }
                });
            }
        }
        // After the unfolded nodes are drawn.
        request_animation_frame(move || {
            let Some(content) = content_ref.get_untracked() else {
                return;
            };
            let candidates = std::iter::once(id.clone()).chain(ancestors(&id).into_iter().rev());
            for candidate in candidates {
                if let Ok(Some(el)) =
                    content.query_selector(&format!("[data-node=\"{candidate}\"]"))
                {
                    let options = web_sys::ScrollIntoViewOptions::new();
                    options.set_block(web_sys::ScrollLogicalPosition::Start);
                    options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
                    el.scroll_into_view_with_scroll_into_view_options(&options);
                    return;
                }
            }
        });
    });
    let tab_button = move |which: SrTab, testid: &'static str, label: &'static str| {
        view! {
            <button
                role="tab"
                data-testid=testid
                class:active=move || tab.get() == which
                aria-selected=move || (tab.get() == which).to_string()
                on:click=move |_| state.update(|s| s.tab = which)
            >
                {move || tr(label)}
            </button>
        }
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
                class="sr-instance-select"
                data-testid="sr-instance-select"
                title=tr("Instance du rapport")
                on:change=move |ev| selected.set(Some(event_target_value(&ev)))
            >
                {options}
            </select>
        })
    };
    let toc = move || {
        if !toc_open.get() {
            return None;
        }
        let Some(Ok((_, doc))) = view.get() else {
            return None;
        };
        let entries = if doc.toc.is_empty() {
            view! { <p class="sr-toc-empty">{tr("Aucune section")}</p> }.into_any()
        } else {
            doc.toc
                .iter()
                .map(|entry| {
                    let id = entry.id.clone();
                    let indent =
                        format!("{}em", 0.6 + 0.9 * f32::from(entry.level.saturating_sub(1)));
                    view! {
                        <button
                            class="sr-toc-entry"
                            data-testid="sr-toc-entry"
                            data-node=entry.id.to_string()
                            data-level=entry.level.to_string()
                            style:padding-left=indent
                            title=entry.text.clone()
                            on:click=move |_| go_to.run(id.clone())
                        >
                            {entry.text.clone()}
                        </button>
                    }
                })
                .collect_view()
                .into_any()
        };
        Some(view! {
            <nav class="sr-toc" data-testid="sr-toc" aria-label=tr("Sommaire")>
                {entries}
            </nav>
        })
    };
    let content = move || {
        match view.get() {
        None => view! { <p class="sr-state" data-testid="sr-loading">{move || tr("Chargement du rapport…")}</p> }
            .into_any(),
        Some(Err(e)) => view! {
            <p class="sr-state error" data-testid="sr-error">
                {move || trf("Rapport illisible : {e}", &[("e", e.clone())])}
            </p>
        }
        .into_any(),
        Some(Ok((report, doc))) => match tab.get() {
            SrTab::Document => document_tab(
                doc,
                Links {
                    report,
                    state_of: link_state,
                    on_link,
                },
                go_to,
            ),
            SrTab::Tree => view! {
                <div class="sr-tree">{tree_node(&doc.tree, toggled, go_to)}</div>
            }
            .into_any(),
        },
    }
    };
    view! {
        <div class="sr-viewport" data-testid=format!("sr-viewport-{index}")>
            <div class="sr-bar">
                <button
                    class="sr-toc-toggle"
                    data-testid="sr-toc-toggle"
                    class:active=move || toc_open.get()
                    aria-pressed=move || toc_open.get().to_string()
                    title=move || tr("Sommaire")
                    on:click=move |_| state.update(|s| s.toc_open = !s.toc_open)
                >
                    "☰"
                </button>
                <div class="sr-tabs" role="tablist">
                    {tab_button(SrTab::Document, "sr-tab-document", "Document")}
                    {tab_button(SrTab::Tree, "sr-tab-tree", "Arborescence")}
                </div>
                {instance_select}
                <button
                    class="sr-load-measures"
                    data-testid="load-sr"
                    title=move || tr("Charger les mesures de ce rapport")
                    on:click=move |_| on_load_measures.run(series_uid.clone())
                >
                    {move || tr("Charger les mesures")}
                </button>
            </div>
            <div class="sr-body">
                {toc}
                <div class="sr-content" node_ref=content_ref>{content}</div>
            </div>
        </div>
    }
}

/// Depth down to which the tree opens unfolded (root 0, sections 1, sub-sections 2).
const TREE_OPEN_DEPTH: usize = 2;

/// Whether a tree node is unfolded: unfolded at opening down to
/// [`TREE_OPEN_DEPTH`], the other way round once toggled.
fn is_unfolded(id: &NodeId, toggled: &HashSet<NodeId>) -> bool {
    (id.0.len() <= TREE_OPEN_DEPTH) != toggled.contains(id)
}

/// Ancestors of a node, root first.
fn ancestors(id: &NodeId) -> Vec<NodeId> {
    (0..id.0.len())
        .map(|n| NodeId(id.0[..n].to_vec()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(path: &[u32]) -> NodeId {
        NodeId(path.to_vec())
    }

    #[test]
    fn tree_opens_unfolded_down_to_sub_sections() {
        let none = HashSet::new();
        assert!(is_unfolded(&id(&[]), &none));
        assert!(is_unfolded(&id(&[5, 1]), &none));
        assert!(!is_unfolded(&id(&[5, 1, 2]), &none));
        let toggled = HashSet::from([id(&[5, 1]), id(&[5, 1, 2])]);
        assert!(!is_unfolded(&id(&[5, 1]), &toggled));
        assert!(is_unfolded(&id(&[5, 1, 2]), &toggled));
    }

    #[test]
    fn ancestors_go_from_the_root_down() {
        assert_eq!(ancestors(&id(&[5, 1, 2])), [id(&[]), id(&[5]), id(&[5, 1])]);
        assert!(ancestors(&id(&[])).is_empty());
    }
}
