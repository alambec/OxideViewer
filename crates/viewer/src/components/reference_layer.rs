//! The reference line of a viewport: where the image of the active viewport cuts its image
//! (`reference-line`, a solid `line`), and, when that image is a slab (BF-04, EF-04.3), the
//! lines of its bounds at ±thickness / 2 (`reference-slab-line`, dashed `path`s, so that the
//! `line` stays alone in its layer).

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::stack::ImageStack;

use crate::components::annotation_layer::LayerView;
use crate::components::viewport::ReferenceSource;
use crate::data::SeriesStore;

/// SVG path of a segment, CSS pixels.
fn segment_d(view: &LayerView, (a, b): (Vec3, Vec3)) -> String {
    let ((x1, y1), (x2, y2)) = (view.to_css(a), view.to_css(b));
    format!("M{x1:.2} {y1:.2}L{x2:.2} {y2:.2}")
}

#[component]
pub fn ReferenceLayer(
    /// The series the viewport shows.
    store: SeriesStore,
    /// The image of the active viewport.
    source: Signal<Option<ReferenceSource>>,
    stack: Signal<Option<Arc<ImageStack>>>,
    view: Signal<Option<LayerView>>,
) -> impl IntoView {
    move || {
        let source = source.get()?;
        let view = view.get()?;
        let lines = source.lines_on(
            store.series_uid(),
            Some(store.study_uid()),
            &*stack.get()?,
            view.slice,
            store.mpr().is_some(),
        )?;
        let ((x1, y1), (x2, y2)) = (view.to_css(lines.line.0), view.to_css(lines.line.1));
        let bounds = lines
            .slab
            .iter()
            .flatten()
            .map(|segment| {
                view! {
                    <path
                        class="reference-slab"
                        data-testid="reference-slab-line"
                        d=segment_d(&view, *segment)
                    />
                }
            })
            .collect_view();
        Some(view! {
            <svg class="reference-layer" data-testid="reference-line" xmlns="http://www.w3.org/2000/svg">
                <line x1=x1 y1=y1 x2=x2 y2=y2 />
                {bounds}
            </svg>
        })
    }
}
