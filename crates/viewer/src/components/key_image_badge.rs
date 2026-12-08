//! The star of a cell showing a key image (BF-26, EF-26.1): top right, under
//! the corner text, with the number of titles when the image has several,
//! and the titles in its tooltip.

use leptos::prelude::*;
use oxideviewer_core::kos::KeyObjectTitle;

use crate::components::icons::star_icon;
use crate::i18n::trf;
use crate::key_images::title_label;

/// Shown only while `titles` (those of the shown image) is not empty:
/// `key-image-badge`, `data-key-titles` = their number.
#[component]
pub fn KeyImageBadge(#[prop(into)] titles: Signal<Vec<KeyObjectTitle>>) -> impl IntoView {
    move || {
        let titles = titles.get();
        (!titles.is_empty()).then(|| {
            let n = titles.len();
            let labels: Vec<String> = titles.iter().map(title_label).collect();
            let tooltip = trf("Image clé : {titles}", &[("titles", labels.join(", "))]);
            view! {
                <div
                    class="key-image-badge"
                    data-testid="key-image-badge"
                    data-key-titles=n.to_string()
                    title=tooltip.clone()
                    aria-label=tooltip
                    role="img"
                >
                    {star_icon()}
                    {(n > 1).then(|| view! { <span class="key-image-count">{n}</span> })}
                </div>
            }
        })
    }
}
