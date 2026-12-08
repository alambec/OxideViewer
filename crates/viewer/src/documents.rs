//! Encapsulated documents (modality `DOC`: PDF, CDA…) opened in grid cells:
//! the instances of each series (newest first), the decoded document of the
//! selected one and, for a PDF, its pages opened in the PDF worker
//! (`pdf_worker`). Created under the workspace `Owner`, like the reports of
//! `sr_documents`: a document stays loaded when the grid cells are rebuilt.
//! The pure part (zoom, page layout, visible pages, file name) is tested
//! natively.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::document::{DocumentKind, EncapsulatedDocument, decode_document};
use oxideviewer_core::pdf::PageSize;
use oxideviewer_core::study::SeriesSummary;
use oxideviewer_dicomweb::DicomWebClient;
use send_wrapper::SendWrapper;

use crate::i18n::tr;
use crate::pdf_worker::{PdfDoc, PdfLayout, open_pdf};
use crate::sr_documents::{SrInstance, order_instances, with_retries};

/// Whether a series holds encapsulated documents, shown in their own kind
/// of cell: modality `DOC`, or instances whose classes were looked up
/// (`waveforms::look_up_classes`) all of an Encapsulated Document class
/// (the PDF report of a hemodynamic study, modality `HD`).
pub fn is_doc_series(series: &SeriesSummary) -> bool {
    series.modality.trim() == "DOC"
        || series.sop_classes.as_ref().is_some_and(|classes| {
            !classes.is_empty()
                && classes
                    .iter()
                    .all(|c| oxideviewer_core::document::is_encapsulated_document_class(c))
        })
}

/// CSS pixels per PDF point at 100 % (96 dpi screen, 72 points per inch).
pub const CSS_PX_PER_POINT: f32 = 96.0 / 72.0;
/// Zoom levels of the − and + buttons, in percent.
pub const ZOOM_STEPS: [f32; 16] = [
    25.0, 33.0, 50.0, 67.0, 75.0, 90.0, 100.0, 110.0, 125.0, 150.0, 175.0, 200.0, 250.0, 300.0,
    400.0, 500.0,
];
/// Space around and between the pages, in CSS pixels.
pub const PAGE_GAP: f32 = 16.0;

/// How the pages are sized in their cell.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Zoom {
    /// The widest page fills the width of the cell.
    #[default]
    FitWidth,
    /// The largest page fits whole in the cell.
    FitPage,
    /// A fixed zoom, in percent of the actual size.
    Percent(f32),
}

/// State of a document cell, kept by the workspace across layout changes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DocViewState {
    pub zoom: Zoom,
}

/// CSS pixels per point for `zoom`, with `pages` shown in a view of
/// `width` × `height` CSS pixels (gaps around the pages taken out).
pub fn css_scale(zoom: Zoom, pages: &[PageSize], width: f32, height: f32) -> f32 {
    let widest = pages.iter().map(|p| p.width).fold(0.0f32, f32::max);
    let tallest = pages.iter().map(|p| p.height).fold(0.0f32, f32::max);
    let fit = |avail: f32, size: f32| {
        if size > 0.0 && avail > 0.0 {
            Some(((avail - 2.0 * PAGE_GAP).max(40.0)) / size)
        } else {
            None
        }
    };
    let scale = match zoom {
        Zoom::Percent(p) => Some(p / 100.0 * CSS_PX_PER_POINT),
        Zoom::FitWidth => fit(width, widest),
        Zoom::FitPage => match (fit(width, widest), fit(height, tallest)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
    };
    scale
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(CSS_PX_PER_POINT)
}

/// Zoom shown for a scale, in whole percent of the actual size.
pub fn zoom_percent(css_scale: f32) -> u32 {
    (css_scale / CSS_PX_PER_POINT * 100.0).round().max(1.0) as u32
}

/// The next zoom step above (`up`) or below the current zoom, which may
/// lie between steps (a fitted zoom); the last step when there is none.
pub fn next_zoom(current: f32, up: bool) -> f32 {
    // A step within half a percent counts as the current one.
    if up {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|s| *s > current + 0.5)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|s| *s < current - 0.5)
            .unwrap_or(ZOOM_STEPS[0])
    }
}

/// Top and height of each page at `scale` CSS pixels per point, stacked
/// with [`PAGE_GAP`] above, between and below them; then the total height.
pub fn page_layout(pages: &[PageSize], scale: f32) -> (Vec<(f32, f32)>, f32) {
    let mut top = PAGE_GAP;
    let boxes = pages
        .iter()
        .map(|p| {
            let height = (p.height * scale).round();
            let b = (top, height);
            top += height + PAGE_GAP;
            b
        })
        .collect();
    (boxes, top)
}

/// Pages that show in a view scrolled to `scroll_top`, `height` high,
/// widened by `margin` pixels above and below: first and last index
/// (`None` without pages).
pub fn visible_pages(
    boxes: &[(f32, f32)],
    scroll_top: f32,
    height: f32,
    margin: f32,
) -> Option<(usize, usize)> {
    let (from, to) = (scroll_top - margin, scroll_top + height + margin);
    let shown: Vec<usize> = boxes
        .iter()
        .enumerate()
        .filter(|(_, (top, h))| top + h >= from && *top <= to)
        .map(|(k, _)| k)
        .collect();
    match (shown.first(), shown.last()) {
        (Some(&a), Some(&b)) => Some((a, b)),
        // Scrolled past every page (cannot happen but on a resize).
        _ if !boxes.is_empty() => Some((boxes.len() - 1, boxes.len() - 1)),
        _ => None,
    }
}

/// The page read in a view scrolled to `scroll_top`, `height` high: the
/// last page whose top is above the first third of the view (the first
/// page otherwise), the last page once scrolled to the bottom.
pub fn current_page(boxes: &[(f32, f32)], scroll_top: f32, height: f32, total: f32) -> usize {
    if boxes.is_empty() {
        return 0;
    }
    if scroll_top + height >= total - 1.0 && scroll_top > 0.0 {
        return boxes.len() - 1;
    }
    let line = scroll_top + height / 3.0;
    boxes.iter().rposition(|(top, _)| *top <= line).unwrap_or(0)
}

/// Whether a page drawn at `drawn` device pixels per point must be drawn
/// again for `wanted`: more than 15 % off (a little blur or waste is better
/// than drawing again at every small resize).
pub fn needs_redraw(drawn: Option<f32>, wanted: f32) -> bool {
    match drawn {
        Some(d) if d > 0.0 => ((d - wanted) / wanted).abs() > 0.15,
        _ => true,
    }
}

/// Name of the saved document: its title (else its series' description,
/// else « document ») made safe, with the extension of its kind.
pub fn download_name(doc: &EncapsulatedDocument, series_description: &str) -> String {
    let base = doc
        .display_title()
        .map(str::to_owned)
        .unwrap_or_else(|| series_description.to_owned());
    format!(
        "{}.{}",
        crate::download::file_stem(&base, "document"),
        doc.kind.extension()
    )
}

/// MIME type the document is saved with (a type the browser knows).
pub fn download_mime(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Pdf => "application/pdf",
        DocumentKind::Cda => "text/xml",
        DocumentKind::Stl => "model/stl",
        DocumentKind::Obj => "model/obj",
        DocumentKind::Mtl => "model/mtl",
        DocumentKind::Other => "application/octet-stream",
    }
}

type Loaded<T> = Option<Result<T, String>>;

/// A PDF opened in the worker, with its pages.
#[derive(Clone)]
pub struct OpenPdf {
    /// SOP Instance UID of the document.
    pub sop_uid: String,
    pub layout: PdfLayout,
    doc: SendWrapper<Rc<PdfDoc>>,
}

impl OpenPdf {
    pub fn doc(&self) -> Rc<PdfDoc> {
        Rc::clone(&self.doc)
    }
}

/// A document series opened in the viewer.
#[derive(Clone)]
pub struct DocSeries {
    instances: RwSignal<Loaded<Vec<SrInstance>>>,
    selected: RwSignal<Option<String>>,
    document: RwSignal<Loaded<Arc<EncapsulatedDocument>>>,
    pdf: RwSignal<Loaded<OpenPdf>>,
}

impl DocSeries {
    /// Instances, newest first, once the metadata is read.
    pub fn instances(&self) -> Signal<Option<Result<Vec<SrInstance>, String>>> {
        self.instances.into()
    }

    /// SOP Instance UID of the instance shown; the newest by default.
    pub fn selected(&self) -> RwSignal<Option<String>> {
        self.selected
    }

    /// Decoded document of the selected instance; `None` while it loads.
    pub fn document(&self) -> Signal<Option<Result<Arc<EncapsulatedDocument>, String>>> {
        self.document.into()
    }

    /// The selected document opened for drawing, when it is a PDF; `None`
    /// while it opens (or for another kind of document).
    pub fn pdf(&self) -> Signal<Option<Result<OpenPdf, String>>> {
        self.pdf.into()
    }

    fn load(client: DicomWebClient, study_uid: String, series_uid: String) -> DocSeries {
        let series = DocSeries {
            instances: RwSignal::new(None),
            selected: RwSignal::new(None),
            document: RwSignal::new(None),
            pdf: RwSignal::new(None),
        };
        let DocSeries {
            instances,
            selected,
            document,
            pdf,
        } = series.clone();
        // Decoded documents by SOP Instance UID: switching back is immediate.
        let decoded = StoredValue::new(HashMap::<String, Arc<EncapsulatedDocument>>::new());
        {
            let (client, study_uid, series_uid) =
                (client.clone(), study_uid.clone(), series_uid.clone());
            leptos::task::spawn_local(async move {
                let result = with_retries(|| client.series_metadata(&study_uid, &series_uid))
                    .await
                    .map(|metas| order_instances(&metas))
                    .map_err(|e| e.to_string());
                match &result {
                    Ok(list) => match list.first() {
                        Some(newest) => {
                            selected.try_update(|s| {
                                s.get_or_insert_with(|| newest.sop_uid.clone());
                            });
                        }
                        None => {
                            document.try_set(Some(Err(tr("série de documents vide").to_owned())));
                        }
                    },
                    Err(e) => {
                        document.try_set(Some(Err(e.clone())));
                    }
                }
                instances.try_set(Some(result));
            });
        }
        // Reads `selected` only and writes `document`: no loop.
        Effect::new(move |_| {
            let Some(sop) = selected.get() else { return };
            if let Some(doc) = decoded.with_value(|d| d.get(&sop).cloned()) {
                document.set(Some(Ok(doc)));
                return;
            }
            document.set(None);
            let (client, study_uid, series_uid) =
                (client.clone(), study_uid.clone(), series_uid.clone());
            leptos::task::spawn_local(async move {
                let result = async {
                    let bytes =
                        with_retries(|| client.retrieve_instance(&study_uid, &series_uid, &sop))
                            .await
                            .map_err(|e| e.to_string())?;
                    decode_document(&bytes)
                        .map(Arc::new)
                        .map_err(|e| e.to_string())
                }
                .await;
                if let Ok(doc) = &result {
                    decoded.try_update_value(|d| d.insert(sop.clone(), doc.clone()));
                }
                // Another instance may have been chosen meanwhile.
                if selected.try_get_untracked().flatten().as_deref() == Some(sop.as_str()) {
                    document.try_set(Some(result));
                }
            });
        });
        // The PDF of the shown document, opened in the worker; the previous
        // one is closed when replaced.
        Effect::new(move |_| {
            let doc = match document.get() {
                Some(Ok(doc)) if doc.kind == DocumentKind::Pdf => doc,
                _ => {
                    if pdf.with_untracked(Option::is_some) {
                        pdf.set(None);
                    }
                    return;
                }
            };
            if pdf.with_untracked(|p| matches!(p, Some(Ok(open)) if open.sop_uid == doc.sop_uid)) {
                return;
            }
            pdf.set(None);
            let data = Rc::new(doc.data.clone());
            let sop = doc.sop_uid.clone();
            leptos::task::spawn_local(async move {
                let result = open_pdf(data).await.map(|(handle, layout)| OpenPdf {
                    sop_uid: sop.clone(),
                    layout,
                    doc: SendWrapper::new(Rc::new(handle)),
                });
                let still = document
                    .try_with_untracked(|d| matches!(d, Some(Ok(d)) if d.sop_uid == sop))
                    .unwrap_or(false);
                if still {
                    pdf.try_set(Some(result));
                }
            });
        });
        series
    }
}

/// The document series opened in the workspace, by series UID.
#[derive(Clone, Copy)]
pub struct DocDocuments {
    owner: StoredValue<Option<Owner>>,
    series: StoredValue<HashMap<String, DocSeries>>,
}

impl Default for DocDocuments {
    fn default() -> Self {
        DocDocuments::new()
    }
}

impl DocDocuments {
    /// To be called by the workspace: its owner keeps the documents.
    pub fn new() -> DocDocuments {
        DocDocuments {
            owner: StoredValue::new(Owner::current()),
            series: StoredValue::new(HashMap::new()),
        }
    }

    /// The document series `series_uid`, loading it the first time.
    pub fn open(&self, client: &DicomWebClient, study_uid: &str, series_uid: &str) -> DocSeries {
        if let Some(open) = self.series.with_value(|s| s.get(series_uid).cloned()) {
            return open;
        }
        let load = || DocSeries::load(client.clone(), study_uid.to_owned(), series_uid.to_owned());
        let series = match self.owner.get_value() {
            Some(owner) => owner.with(load),
            None => load(),
        };
        self.series
            .update_value(|s| _ = s.insert(series_uid.to_owned(), series.clone()));
        series
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A4: PageSize = PageSize {
        width: 595.0,
        height: 842.0,
    };
    const LANDSCAPE: PageSize = PageSize {
        width: 842.0,
        height: 595.0,
    };

    #[test]
    fn fitted_zooms_fill_the_view_and_percents_are_actual_size() {
        let w = css_scale(Zoom::FitWidth, &[A4, LANDSCAPE], 874.0, 500.0);
        assert!((842.0 * w - (874.0 - 2.0 * PAGE_GAP)).abs() < 1e-3);
        let p = css_scale(Zoom::FitPage, &[A4], 2000.0, 874.0);
        assert!((842.0 * p - (874.0 - 2.0 * PAGE_GAP)).abs() < 1e-3);
        let actual = css_scale(Zoom::Percent(100.0), &[A4], 10.0, 10.0);
        assert_eq!(actual, CSS_PX_PER_POINT);
        assert_eq!(zoom_percent(actual), 100);
        // Before the cell is measured: actual size, never zero.
        assert_eq!(css_scale(Zoom::FitWidth, &[A4], 0.0, 0.0), CSS_PX_PER_POINT);
        assert_eq!(
            css_scale(Zoom::FitWidth, &[], 800.0, 600.0),
            CSS_PX_PER_POINT
        );
    }

    #[test]
    fn zoom_steps_go_from_between_steps_to_the_next() {
        assert_eq!(next_zoom(100.0, true), 110.0);
        assert_eq!(next_zoom(100.0, false), 90.0);
        assert_eq!(next_zoom(104.0, false), 100.0);
        assert_eq!(next_zoom(104.0, true), 110.0);
        assert_eq!(next_zoom(100.3, true), 110.0);
        assert_eq!(next_zoom(500.0, true), 500.0);
        assert_eq!(next_zoom(25.0, false), 25.0);
        assert_eq!(next_zoom(10.0, true), 25.0);
    }

    #[test]
    fn pages_stack_with_gaps_and_the_view_finds_them() {
        let (boxes, total) = page_layout(&[A4, A4, A4], 1.0);
        assert_eq!(boxes, vec![(16.0, 842.0), (874.0, 842.0), (1732.0, 842.0)]);
        assert_eq!(total, 2590.0);
        assert_eq!(visible_pages(&boxes, 0.0, 600.0, 0.0), Some((0, 0)));
        assert_eq!(visible_pages(&boxes, 700.0, 600.0, 0.0), Some((0, 1)));
        assert_eq!(visible_pages(&boxes, 700.0, 600.0, 600.0), Some((0, 2)));
        assert_eq!(visible_pages(&[], 0.0, 600.0, 0.0), None);
        assert_eq!(current_page(&boxes, 0.0, 600.0, total), 0);
        // The second page's top passes the first third of the view.
        assert_eq!(current_page(&boxes, 700.0, 600.0, total), 1);
        assert_eq!(current_page(&boxes, 600.0, 600.0, total), 0);
        // At the bottom: the last page, even if its top is lower.
        assert_eq!(current_page(&boxes, total - 600.0, 600.0, total), 2);
    }

    #[test]
    fn pages_are_drawn_again_only_well_off_their_scale() {
        assert!(needs_redraw(None, 2.0));
        assert!(!needs_redraw(Some(2.0), 2.2));
        assert!(needs_redraw(Some(2.0), 2.5));
        assert!(needs_redraw(Some(2.0), 1.6));
    }

    fn doc(title: &str, kind: DocumentKind) -> EncapsulatedDocument {
        EncapsulatedDocument {
            sop_uid: "1.2".into(),
            sop_class_uid: String::new(),
            mime_type: String::new(),
            kind,
            title: title.into(),
            concept: None,
            content_date: None,
            content_time: None,
            instance_number: None,
            burned_in_annotation: None,
            data: vec![1],
        }
    }

    #[test]
    fn documents_are_saved_under_their_title() {
        assert_eq!(
            download_name(&doc("Compte rendu : thorax", DocumentKind::Pdf), "S"),
            "Compte_rendu_thorax.pdf"
        );
        assert_eq!(
            download_name(&doc("", DocumentKind::Cda), "Lettre CDA"),
            "Lettre_CDA.xml"
        );
        assert_eq!(
            download_name(&doc("", DocumentKind::Stl), ""),
            "document.stl"
        );
        assert_eq!(download_mime(DocumentKind::Pdf), "application/pdf");
    }
}
