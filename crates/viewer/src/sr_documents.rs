//! Structured reports opened in grid cells: the instances of each SR series
//! (newest first) and the decoded document of the selected one. Created
//! under the workspace `Owner`, like the `SeriesStore`s: a report stays
//! decoded when the grid cells are rebuilt.

use std::collections::HashMap;
use std::sync::Arc;

use dicom_dictionary_std::tags;
use leptos::prelude::*;
use oxideviewer_core::loader::MAX_ATTEMPTS;
use oxideviewer_core::sr::view::{DocumentView, format_date, format_person, format_time};
use oxideviewer_core::sr::{SrDocument, decode_sr};
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_dicomweb::{DicomWebClient, DicomWebError};

use crate::i18n::{tr, trf};

/// One instance of an SR series, as listed by its metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrInstance {
    pub sop_uid: String,
    pub content_date: String,
    pub content_time: String,
    pub instance_number: Option<i32>,
}

/// Instances of an SR series, newest first (content date and time, then
/// instance number).
pub fn order_instances(metas: &[InstanceMeta]) -> Vec<SrInstance> {
    let text = |m: &InstanceMeta, tag| m.raw.str(tag).unwrap_or_default().trim().to_owned();
    let mut list: Vec<SrInstance> = metas
        .iter()
        .map(|m| SrInstance {
            sop_uid: m.sop_instance_uid.clone(),
            content_date: text(m, tags::CONTENT_DATE),
            content_time: text(m, tags::CONTENT_TIME),
            instance_number: m.instance_number,
        })
        .collect();
    list.sort_by(|a, b| {
        (&b.content_date, &b.content_time, b.instance_number).cmp(&(
            &a.content_date,
            &a.content_time,
            a.instance_number,
        ))
    });
    list
}

/// Label of an instance in the instance selector: `DD/MM/YYYY HH:MM` of its
/// content, else « Instance n » (its instance number, else its position).
pub fn instance_label(instance: &SrInstance, position: usize) -> String {
    if instance.content_date.is_empty() {
        let n = instance
            .instance_number
            .map_or(position + 1, |n| n.max(0) as usize);
        return trf("Instance {n}", &[("n", n.to_string())]);
    }
    let mut label = format_date(&instance.content_date);
    if !instance.content_time.is_empty() {
        label.push(' ');
        label.push_str(&format_time(&instance.content_time));
    }
    label
}

/// Labels of the instance selector, in order: [`instance_label`], followed
/// by « (n) » (instance number, else position) when two labels are the same.
pub fn instance_labels(instances: &[SrInstance]) -> Vec<String> {
    let labels: Vec<String> = instances
        .iter()
        .enumerate()
        .map(|(k, i)| instance_label(i, k))
        .collect();
    labels
        .iter()
        .enumerate()
        .map(|(k, label)| {
            if labels.iter().filter(|l| *l == label).count() < 2 {
                return label.clone();
            }
            let n = instances[k]
                .instance_number
                .map_or(k + 1, |n| n.max(0) as usize);
            format!("{label} ({n})")
        })
        .collect()
}

/// Whether a request may succeed if made again: network errors, server
/// errors (5xx) and « too many requests ».
fn is_transient(e: &DicomWebError) -> bool {
    match e {
        DicomWebError::Http(_) => true,
        DicomWebError::Status { status, .. } => *status >= 500 || *status == 429,
        _ => false,
    }
}

/// Delay before the second attempt, doubled before the third.
const RETRY_DELAY_MS: i32 = 300;

/// `request` made up to `MAX_ATTEMPTS` times while it fails transiently.
pub(crate) async fn with_retries<T, F, Fut>(mut request: F) -> Result<T, DicomWebError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, DicomWebError>>,
{
    let mut attempt = 1u8;
    loop {
        match request().await {
            Err(e) if attempt < MAX_ATTEMPTS && is_transient(&e) => {
                crate::pages::viewer::sleep(RETRY_DELAY_MS << (attempt - 1)).await;
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// Parts of the line under a report's title: verifiers (else authors),
/// content date and time, institution (else the verifiers' organisation).
pub fn meta_parts(view: &DocumentView) -> Vec<String> {
    let header = &view.header;
    let mut parts = Vec::new();
    let verifiers: Vec<String> = header
        .verifiers
        .iter()
        .map(|v| format_person(&v.name))
        .filter(|n| !n.is_empty())
        .collect();
    let people = if verifiers.is_empty() {
        view.authors.clone()
    } else {
        verifiers
    };
    if !people.is_empty() {
        parts.push(people.join(", "));
    }
    let when = [
        header.content_date.as_deref().map(format_date),
        header.content_time.as_deref().map(format_time),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    if !when.is_empty() {
        parts.push(when);
    }
    let place = header
        .institution
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| header.verifiers.iter().find_map(|v| v.organization.clone()));
    if let Some(place) = place {
        parts.push(place.trim().to_owned());
    }
    parts
}

type Loaded<T> = Option<Result<T, String>>;

/// An SR series opened in the viewer.
#[derive(Clone)]
pub struct SrSeries {
    instances: RwSignal<Loaded<Vec<SrInstance>>>,
    selected: RwSignal<Option<String>>,
    document: RwSignal<Loaded<Arc<SrDocument>>>,
}

impl SrSeries {
    /// Instances, newest first, once the metadata is read.
    pub fn instances(&self) -> Signal<Option<Result<Vec<SrInstance>, String>>> {
        self.instances.into()
    }

    /// SOP Instance UID of the instance shown; the newest by default.
    pub fn selected(&self) -> RwSignal<Option<String>> {
        self.selected
    }

    /// Decoded document of the selected instance; `None` while it loads.
    pub fn document(&self) -> Signal<Option<Result<Arc<SrDocument>, String>>> {
        self.document.into()
    }

    fn load(client: DicomWebClient, study_uid: String, series_uid: String) -> SrSeries {
        let series = SrSeries {
            instances: RwSignal::new(None),
            selected: RwSignal::new(None),
            document: RwSignal::new(None),
        };
        let SrSeries {
            instances,
            selected,
            document,
        } = series.clone();
        // Decoded documents by SOP Instance UID: switching back is immediate.
        let decoded = StoredValue::new(HashMap::<String, Arc<SrDocument>>::new());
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
                            document.try_set(Some(Err(tr("série SR vide").to_owned())));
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
                    decode_sr(&bytes).map(Arc::new).map_err(|e| e.to_string())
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
        series
    }
}

/// The SR series opened in the workspace, by series UID.
#[derive(Clone, Copy)]
pub struct SrDocuments {
    owner: StoredValue<Option<Owner>>,
    series: StoredValue<HashMap<String, SrSeries>>,
}

impl Default for SrDocuments {
    fn default() -> Self {
        SrDocuments::new()
    }
}

impl SrDocuments {
    /// To be called by the workspace: its owner keeps the reports.
    pub fn new() -> SrDocuments {
        SrDocuments {
            owner: StoredValue::new(Owner::current()),
            series: StoredValue::new(HashMap::new()),
        }
    }

    /// The report series `series_uid`, loading it the first time.
    pub fn open(&self, client: &DicomWebClient, study_uid: &str, series_uid: &str) -> SrSeries {
        if let Some(open) = self.series.with_value(|s| s.get(series_uid).cloned()) {
            return open;
        }
        let load = || SrSeries::load(client.clone(), study_uid.to_owned(), series_uid.to_owned());
        let series = match self.owner.get_value() {
            Some(owner) => owner.with(load),
            None => load(),
        };
        self.series
            .update_value(|s| _ = s.insert(series_uid.to_owned(), series.clone()));
        series
    }

    /// Instance chosen in the cell showing `series_uid`, if it is open.
    pub fn selected_sop(&self, series_uid: &str) -> Option<String> {
        self.series
            .try_with_value(|s| s.get(series_uid).map(|s| s.selected.get_untracked()))
            .flatten()
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::sr::{SrHeaderInfo, Verifier};
    use serde_json::json;

    fn meta(sop: &str, date: &str, time: &str, number: i32) -> InstanceMeta {
        InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": [sop]},
                "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.88.33"]},
                "00080060": {"vr": "CS", "Value": ["SR"]},
                "00080023": {"vr": "DA", "Value": [date]},
                "00080033": {"vr": "TM", "Value": [time]},
                "00200013": {"vr": "IS", "Value": [number]}
            }))
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn instances_are_ordered_newest_first() {
        let metas = [
            meta("1", "20261101", "090000", 1),
            meta("2", "20261102", "080000", 2),
            meta("3", "20261102", "080000", 3),
        ];
        let sops: Vec<String> = order_instances(&metas)
            .into_iter()
            .map(|i| i.sop_uid)
            .collect();
        assert_eq!(sops, ["3", "2", "1"]);
    }

    #[test]
    fn instances_are_labelled_by_content_date() {
        let instance = |date: &str, time: &str, number| SrInstance {
            sop_uid: "1".into(),
            content_date: date.into(),
            content_time: time.into(),
            instance_number: number,
        };
        assert_eq!(
            instance_label(&instance("20261031", "091500", Some(2)), 0),
            "31/10/2026 09:15"
        );
        assert_eq!(
            instance_label(&instance("20261031", "", Some(2)), 0),
            "31/10/2026"
        );
        assert_eq!(instance_label(&instance("", "", Some(7)), 0), "Instance 7");
        assert_eq!(instance_label(&instance("", "0915", None), 2), "Instance 3");
    }

    #[test]
    fn network_and_server_errors_are_retried() {
        let status = |status| DicomWebError::Status {
            status,
            body: String::new(),
        };
        assert!(is_transient(&DicomWebError::Http("reset".into())));
        assert!(is_transient(&status(500)));
        assert!(is_transient(&status(503)));
        assert!(is_transient(&status(429)));
        assert!(!is_transient(&status(404)));
        assert!(!is_transient(&status(401)));
        assert!(!is_transient(&DicomWebError::MissingBoundary));
    }

    #[test]
    fn same_labels_get_the_instance_number() {
        let instance = |date: &str, number| SrInstance {
            sop_uid: "1".into(),
            content_date: date.into(),
            content_time: "0915".into(),
            instance_number: number,
        };
        let list = [
            instance("20261031", Some(3)),
            instance("20261031", None),
            instance("20261030", Some(1)),
        ];
        assert_eq!(
            instance_labels(&list),
            [
                "31/10/2026 09:15 (3)",
                "31/10/2026 09:15 (2)",
                "30/10/2026 09:15"
            ]
        );
    }

    fn view(header: SrHeaderInfo, authors: Vec<String>) -> DocumentView {
        use oxideviewer_core::sr::view::{NodeId, TreeNode};
        DocumentView {
            title: String::new(),
            header,
            authors,
            blocks: Vec::new(),
            toc: Vec::new(),
            tree: TreeNode {
                id: NodeId(Vec::new()),
                relationship: "",
                value_type: "CONTAINER".into(),
                concept: String::new(),
                value: String::new(),
                reference: None,
                children: Vec::new(),
            },
        }
    }

    #[test]
    fn meta_line_names_verifiers_date_and_institution() {
        let header = SrHeaderInfo {
            verifiers: vec![Verifier {
                name: "Martin^Jean".into(),
                organization: Some("CHU Exemple".into()),
                datetime: None,
            }],
            content_date: Some("20261102".into()),
            content_time: Some("143000".into()),
            ..Default::default()
        };
        assert_eq!(
            meta_parts(&view(header, vec!["Auteur".into()])),
            ["Jean Martin", "02/11/2026 14:30", "CHU Exemple"]
        );
        let unverified = SrHeaderInfo {
            institution: Some("Clinique".into()),
            ..Default::default()
        };
        assert_eq!(
            meta_parts(&view(unverified, vec!["Jeanne Dupont".into()])),
            ["Jeanne Dupont", "Clinique"]
        );
        assert!(meta_parts(&view(SrHeaderInfo::default(), Vec::new())).is_empty());
    }
}
