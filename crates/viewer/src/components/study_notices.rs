//! Banners above the cells about the studies of the address (BF-06): a
//! study not opened because it is of another patient (`study-refused`),
//! missing (`study-missing`), beyond the four open together
//! (`studies-ignored`), each dismissible; and, while a study of the same
//! Patient ID under another name is open, a permanent warning naming both
//! (`patient-name-mismatch`). Texts: `studies::notice_text`.

use leptos::prelude::*;

use crate::i18n::{lang, tr};
use crate::studies::{OpenStudies, StudyNotice, notice_text};

#[component]
pub fn StudyNotices(notices: RwSignal<Vec<StudyNotice>>) -> impl IntoView {
    let studies = expect_context::<OpenStudies>();
    let rows = move || {
        let current = studies.current().map(|s| s.summary).unwrap_or_default();
        let lang = lang();
        notices
            .get()
            .into_iter()
            .enumerate()
            .map(|(i, notice)| {
                let text = notice_text(&notice, &current, lang);
                let warning = !notice.dismissible();
                let dismiss = notice.dismissible().then(|| {
                    view! {
                        <button
                            class="icon study-notice-close"
                            data-testid="study-notice-close"
                            title=move || tr("Masquer cet avis")
                            aria-label=move || tr("Masquer cet avis")
                            on:click=move |_| {
                                notices.update(|list| {
                                    if i < list.len() {
                                        list.remove(i);
                                    }
                                });
                            }
                        >
                            "×"
                        </button>
                    }
                });
                view! {
                    <div
                        class="study-notice"
                        class:warning=warning
                        data-testid=notice.testid()
                        data-study-uid=notice.study_uid().map(str::to_owned)
                        role=if warning { "alert" } else { "status" }
                    >
                        <span class="study-notice-text">{text}</span>
                        {dismiss}
                    </div>
                }
            })
            .collect_view()
    };
    view! { {rows} }
}
