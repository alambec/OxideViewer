//! Summary of a presentation state read from WADO-RS metadata (no pixel decoding).

use dicom_dictionary_std::tags;

use super::{ImageSelector, PrKind};
use crate::json::DicomJson;
use crate::sr::view::format_person;

/// What the study list shows about a presentation state.
#[derive(Debug, Clone, PartialEq)]
pub struct PresentationSummary {
    pub sop_instance_uid: String,
    pub sop_class_uid: String,
    pub series_uid: String,
    pub kind: PrKind,
    pub label: String,
    pub description: String,
    pub creation_date: String,
    pub creation_time: String,
    pub creator: String,
    pub instance_number: Option<i32>,
    pub references: Vec<ImageSelector>,
}

impl PresentationSummary {
    /// `None` if the instance is not a presentation state.
    pub fn from_json(json: &DicomJson) -> Option<PresentationSummary> {
        let sop_class_uid = json.str(tags::SOP_CLASS_UID)?.trim().to_string();
        let kind = PrKind::of(&sop_class_uid)?;
        let sop_instance_uid = json.str(tags::SOP_INSTANCE_UID).filter(|u| !u.is_empty())?;
        let mut references = Vec::new();
        for series in json.sequence(tags::REFERENCED_SERIES_SEQUENCE) {
            let series_uid = series.str(tags::SERIES_INSTANCE_UID).unwrap_or_default();
            for image in series.sequence(tags::REFERENCED_IMAGE_SEQUENCE) {
                let Some(sop_uid) = image.str(tags::REFERENCED_SOP_INSTANCE_UID) else {
                    continue;
                };
                let frames = image
                    .f64s(tags::REFERENCED_FRAME_NUMBER)
                    .into_iter()
                    .filter(|f| *f >= 1.0 && f.fract() == 0.0)
                    .map(|f| f as u32)
                    .collect();
                references.push(ImageSelector {
                    series_uid: series_uid.clone(),
                    sop_uid,
                    frames,
                });
            }
        }
        let s = |tag| json.str(tag).unwrap_or_default();
        Some(PresentationSummary {
            sop_instance_uid,
            sop_class_uid,
            series_uid: s(tags::SERIES_INSTANCE_UID),
            kind,
            label: s(tags::CONTENT_LABEL),
            description: s(tags::CONTENT_DESCRIPTION),
            creation_date: s(tags::PRESENTATION_CREATION_DATE),
            creation_time: s(tags::PRESENTATION_CREATION_TIME),
            creator: format_person(&s(tags::CONTENT_CREATOR_NAME)),
            instance_number: json.i32(tags::INSTANCE_NUMBER),
            references,
        })
    }

    /// Number of images referenced in series `series_uid`.
    pub fn references_series(&self, series_uid: &str) -> usize {
        self.references
            .iter()
            .filter(|r| r.series_uid == series_uid)
            .count()
    }
}

/// Newest first: creation date and time, then instance number, then UID (all descending).
pub fn order_newest_first(list: &mut [PresentationSummary]) {
    list.sort_by(|a, b| {
        (
            &b.creation_date,
            &b.creation_time,
            b.instance_number,
            &b.sop_instance_uid,
        )
            .cmp(&(
                &a.creation_date,
                &a.creation_time,
                a.instance_number,
                &a.sop_instance_uid,
            ))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr_json() -> DicomJson {
        DicomJson::from_value(json!({
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.11.1"]},
            "00080018": {"vr": "UI", "Value": ["1.9.9"]},
            "0020000E": {"vr": "UI", "Value": ["1.9"]},
            "00200013": {"vr": "IS", "Value": [4]},
            "00700080": {"vr": "CS", "Value": ["LABEL"]},
            "00700081": {"vr": "LO", "Value": ["Une description"]},
            "00700082": {"vr": "DA", "Value": ["20261103"]},
            "00700083": {"vr": "TM", "Value": ["080000"]},
            "00700084": {"vr": "PN", "Value": [{"Alphabetic": "Dupont^Marie"}]},
            "00081115": {"vr": "SQ", "Value": [{
                "0020000E": {"vr": "UI", "Value": ["1.1"]},
                "00081140": {"vr": "SQ", "Value": [
                    {"00081150": {"vr": "UI", "Value": ["1.0"]},
                     "00081155": {"vr": "UI", "Value": ["1.1.1"]},
                     "00081160": {"vr": "IS", "Value": [2, 3]}},
                    {"00081155": {"vr": "UI", "Value": ["1.1.2"]}}
                ]}
            }]}
        }))
        .unwrap()
    }

    fn summary(date: &str, time: &str, n: Option<i32>, uid: &str) -> PresentationSummary {
        PresentationSummary {
            sop_instance_uid: uid.into(),
            sop_class_uid: String::new(),
            series_uid: String::new(),
            kind: PrKind::Grayscale,
            label: String::new(),
            description: String::new(),
            creation_date: date.into(),
            creation_time: time.into(),
            creator: String::new(),
            instance_number: n,
            references: Vec::new(),
        }
    }

    #[test]
    fn summary_reads_identity_and_references_from_metadata() {
        let s = PresentationSummary::from_json(&pr_json()).unwrap();
        assert_eq!(s.sop_instance_uid, "1.9.9");
        assert_eq!(s.series_uid, "1.9");
        assert_eq!(s.kind, PrKind::Grayscale);
        assert_eq!(s.label, "LABEL");
        assert_eq!(s.description, "Une description");
        assert_eq!(s.creation_date, "20261103");
        assert_eq!(s.creation_time, "080000");
        assert_eq!(s.creator, "Marie Dupont");
        assert_eq!(s.instance_number, Some(4));
        assert_eq!(
            s.references,
            vec![
                ImageSelector {
                    series_uid: "1.1".into(),
                    sop_uid: "1.1.1".into(),
                    frames: vec![2, 3]
                },
                ImageSelector {
                    series_uid: "1.1".into(),
                    sop_uid: "1.1.2".into(),
                    frames: vec![]
                },
            ]
        );
    }

    #[test]
    fn summary_of_a_non_pr_instance_is_none() {
        let ct = DicomJson::from_value(json!({
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
            "00080018": {"vr": "UI", "Value": ["1.2"]}
        }))
        .unwrap();
        assert!(PresentationSummary::from_json(&ct).is_none());
    }

    #[test]
    fn summaries_are_ordered_newest_first() {
        let mut list = vec![
            summary("20261102", "0900", Some(1), "a"),
            summary("20261103", "0800", Some(1), "b"),
            summary("20261103", "0800", Some(2), "c"),
        ];
        order_newest_first(&mut list);
        let uids: Vec<_> = list.iter().map(|s| s.sop_instance_uid.as_str()).collect();
        assert_eq!(uids, ["c", "b", "a"]);
    }

    #[test]
    fn references_series_counts_images_of_that_series() {
        let s = PresentationSummary::from_json(&pr_json()).unwrap();
        assert_eq!(s.references_series("1.1"), 2);
        assert_eq!(s.references_series("other"), 0);
    }
}
