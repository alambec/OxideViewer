//! QIDO-RS study search parameters.

/// Attributes requested on top of the QIDO-RS defaults: study description,
/// modalities, series/instance counts, birth date and sex.
/// Study description, modalities, series and instance counts, birth date,
/// sex and Issuer of Patient ID (BF-06: compared by the viewer, never sent
/// as a filter, see `StudyQuery`).
const STUDY_INCLUDE_FIELDS: &str = "00081030,00080061,00201206,00201208,00100030,00100040,00100021";

/// Filters of a study search. Empty or blank filters are not sent. There is
/// no Issuer of Patient ID filter (BF-06): the IDC proxy answers 400 to it
/// and Orthanc drops the studies without issuer; it is asked for in
/// `includefield` and compared by the caller.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StudyQuery {
    /// One study, by its UID (BF-06: one request per study, the IDC answers
    /// 204 to a list of UIDs).
    pub study_uid: Option<String>,
    /// Matched as `*value*` unless it already contains a wildcard.
    pub patient_name: Option<String>,
    pub patient_id: Option<String>,
    pub accession_number: Option<String>,
    /// Matched as `*value*` unless it already contains a wildcard.
    pub description: Option<String>,
    /// `YYYYMMDD`, inclusive.
    pub date_from: Option<String>,
    /// `YYYYMMDD`, inclusive.
    pub date_to: Option<String>,
    pub modalities: Vec<String>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

fn non_blank(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

fn wildcard(value: &str) -> String {
    if value.contains('*') || value.contains('?') {
        value.to_owned()
    } else {
        format!("*{value}*")
    }
}

impl StudyQuery {
    /// URL query parameters for `GET {qido}/studies`.
    pub fn to_query_pairs(&self) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        let mut push = |k: &str, v: String| pairs.push((k.to_owned(), v));
        if let Some(v) = non_blank(&self.study_uid) {
            push("StudyInstanceUID", v.to_owned());
        }
        if let Some(v) = non_blank(&self.patient_name) {
            push("PatientName", wildcard(v));
        }
        if let Some(v) = non_blank(&self.patient_id) {
            push("PatientID", v.to_owned());
        }
        if let Some(v) = non_blank(&self.accession_number) {
            push("AccessionNumber", v.to_owned());
        }
        if let Some(v) = non_blank(&self.description) {
            push("StudyDescription", wildcard(v));
        }
        let (from, to) = (non_blank(&self.date_from), non_blank(&self.date_to));
        if from.is_some() || to.is_some() {
            push(
                "StudyDate",
                format!("{}-{}", from.unwrap_or(""), to.unwrap_or("")),
            );
        }
        if !self.modalities.is_empty() {
            push("ModalitiesInStudy", self.modalities.join(","));
        }
        if let Some(limit) = self.limit {
            push("limit", limit.to_string());
        }
        if let Some(offset) = self.offset {
            push("offset", offset.to_string());
        }
        push("includefield", STUDY_INCLUDE_FIELDS.to_owned());
        pairs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn empty_query_only_has_includefield() {
        let pairs = StudyQuery::default().to_query_pairs();
        assert_eq!(pairs.len(), 1);
        assert_eq!(
            get(&pairs, "includefield"),
            Some("00081030,00080061,00201206,00201208,00100030,00100040,00100021")
        );
    }

    #[test]
    fn the_issuer_is_asked_for_never_filtered_on() {
        let q = StudyQuery {
            patient_id: Some("OXV-1".into()),
            limit: Some(201),
            ..Default::default()
        };
        let pairs = q.to_query_pairs();
        assert!(
            get(&pairs, "includefield")
                .unwrap()
                .split(',')
                .any(|t| t == "00100021")
        );
        assert!(
            pairs
                .iter()
                .all(|(k, _)| k != "IssuerOfPatientID" && k != "00100021")
        );
        assert_eq!(get(&pairs, "PatientID"), Some("OXV-1"));
        assert_eq!(get(&pairs, "limit"), Some("201"));
    }

    #[test]
    fn query_wildcards_name_and_description() {
        let q = StudyQuery {
            patient_name: Some("doe".into()),
            description: Some("tho*".into()),
            patient_id: Some("PID1".into()),
            accession_number: Some("ACC".into()),
            ..Default::default()
        };
        let pairs = q.to_query_pairs();
        assert_eq!(get(&pairs, "PatientName"), Some("*doe*"));
        assert_eq!(get(&pairs, "StudyDescription"), Some("tho*"));
        assert_eq!(get(&pairs, "PatientID"), Some("PID1"));
        assert_eq!(get(&pairs, "AccessionNumber"), Some("ACC"));
    }

    #[test]
    fn query_by_study_uid_names_one_study() {
        let q = StudyQuery {
            study_uid: Some(" 1.2.3 ".into()),
            ..Default::default()
        };
        let pairs = q.to_query_pairs();
        assert_eq!(get(&pairs, "StudyInstanceUID"), Some("1.2.3"));
        // Never with a wildcard: the exact study.
        assert_eq!(pairs.len(), 2);
    }

    #[test]
    fn blank_filters_are_omitted() {
        let q = StudyQuery {
            patient_name: Some("  ".into()),
            ..Default::default()
        };
        assert_eq!(get(&q.to_query_pairs(), "PatientName"), None);
    }

    #[test]
    fn query_date_range_open_ended() {
        let from = StudyQuery {
            date_from: Some("20240101".into()),
            ..Default::default()
        };
        assert_eq!(get(&from.to_query_pairs(), "StudyDate"), Some("20240101-"));
        let to = StudyQuery {
            date_to: Some("20241231".into()),
            ..Default::default()
        };
        assert_eq!(get(&to.to_query_pairs(), "StudyDate"), Some("-20241231"));
        let both = StudyQuery {
            date_from: Some("20240101".into()),
            date_to: Some("20241231".into()),
            ..Default::default()
        };
        assert_eq!(
            get(&both.to_query_pairs(), "StudyDate"),
            Some("20240101-20241231")
        );
    }

    #[test]
    fn query_modalities_limit_offset() {
        let q = StudyQuery {
            modalities: vec!["CT".into(), "MR".into()],
            limit: Some(25),
            offset: Some(50),
            ..Default::default()
        };
        let pairs = q.to_query_pairs();
        assert_eq!(get(&pairs, "ModalitiesInStudy"), Some("CT,MR"));
        assert_eq!(get(&pairs, "limit"), Some("25"));
        assert_eq!(get(&pairs, "offset"), Some("50"));
    }
}
