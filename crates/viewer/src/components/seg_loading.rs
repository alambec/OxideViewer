//! Loading bars of the SEG series being loaded: their step (download, series
//! opened, frames, decoding, display) and how far into it, at the top of
//! the right panel and on the SEG's card, so that a large segmentation never
//! looks like a frozen page.

use leptos::prelude::*;
use oxideviewer_core::study::SeriesSummary;

use crate::i18n::tr;
use crate::seg_source::{SegLoads, SegProgress, SegStep};

/// Test id value of a step.
fn step_code(step: SegStep) -> &'static str {
    match step {
        SegStep::Download => "download",
        SegStep::Series => "series",
        SegStep::Frames => "frames",
        SegStep::Decode => "decode",
        SegStep::Show => "show",
    }
}

/// A bar for `progress`: filled to its percent, or sweeping while the length
/// of its step is not known.
pub fn progress_bar(progress: SegProgress, testid: &'static str) -> impl IntoView {
    let percent = progress.percent();
    view! {
        <div
            class="load-progress"
            class:indeterminate=percent.is_none()
            role="progressbar"
            aria-valuemin="0"
            aria-valuemax="100"
            aria-valuenow=percent.map(|p| p.to_string())
            aria-valuetext=progress.label()
            title=progress.label()
            data-testid=testid
            data-step=step_code(progress.step)
            data-done=progress.done.to_string()
            data-total=progress.total.to_string()
        >
            <div
                class="load-progress-fill"
                style:width=percent.map(|p| format!("{p}%"))
            ></div>
        </div>
    }
}

/// The loads in progress, each with the name of its series, its step and
/// its bar; nothing when none.
#[component]
pub fn SegLoadingBars(loads: SegLoads, series: Signal<Vec<SeriesSummary>>) -> impl IntoView {
    move || {
        let all = loads.all();
        (!all.is_empty()).then(|| {
            let items = all
                .into_iter()
                .map(|(uid, progress)| {
                    let name = series.with_untracked(|list| {
                        list.iter()
                            .find(|s| s.series_uid == uid)
                            .map(|s| s.description.trim().to_owned())
                            .filter(|d| !d.is_empty())
                    });
                    let name = name.unwrap_or_else(|| tr("Segmentation").to_owned());
                    view! {
                        <div class="seg-loading-item" data-testid="seg-loading-item">
                            <div class="seg-loading-text">
                                <span class="seg-loading-name" title=name.clone()>{name.clone()}</span>
                                <span class="seg-loading-step">{progress.label()}</span>
                            </div>
                            {progress_bar(progress, "seg-loading-bar")}
                        </div>
                    }
                })
                .collect_view();
            view! {
                <div class="seg-loading" data-testid="seg-loading" role="status" aria-live="polite">
                    {items}
                </div>
            }
        })
    }
}
