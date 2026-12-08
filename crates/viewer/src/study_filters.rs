//! Study list filters, query mapping and client-side sorting.

use std::cmp::Ordering;

use oxideviewer_core::study::StudySummary;
use oxideviewer_dicomweb::StudyQuery;

use crate::format::input_date_to_da;

/// Raw values of the filter inputs (dates as `YYYY-MM-DD`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StudyFilters {
    pub patient_name: String,
    pub patient_id: String,
    pub accession: String,
    pub description: String,
    pub date_from: String,
    pub date_to: String,
    /// Modalities separated by commas and/or spaces.
    pub modalities: String,
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

impl StudyFilters {
    /// Query for page `page` (0-based). One extra row is requested to know
    /// whether a next page exists.
    pub fn to_query(&self, page: u32, page_size: u32) -> StudyQuery {
        StudyQuery {
            patient_name: non_empty(&self.patient_name),
            patient_id: non_empty(&self.patient_id),
            accession_number: non_empty(&self.accession),
            description: non_empty(&self.description),
            date_from: input_date_to_da(&self.date_from),
            date_to: input_date_to_da(&self.date_to),
            modalities: self
                .modalities
                .split([',', ' '])
                .filter(|m| !m.is_empty())
                .map(str::to_ascii_uppercase)
                .collect(),
            limit: Some(page_size + 1),
            offset: Some(page * page_size),
            study_uid: None,
        }
    }
}

/// Sortable study list columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    PatientName,
    PatientId,
    StudyDate,
    Description,
    Modalities,
    Accession,
    Instances,
}

/// Stable sort; text is compared case-insensitively and unknown instance
/// counts always come last.
pub fn sort_studies(studies: &mut [StudySummary], key: SortKey, ascending: bool) {
    let text = |s: &StudySummary| -> String {
        match key {
            SortKey::PatientName => s.patient_name.to_lowercase(),
            SortKey::PatientId => s.patient_id.to_lowercase(),
            SortKey::StudyDate => format!("{}{}", s.study_date, s.study_time),
            SortKey::Description => s.description.to_lowercase(),
            SortKey::Modalities => s.modalities.join(",").to_lowercase(),
            SortKey::Accession => s.accession_number.to_lowercase(),
            SortKey::Instances => String::new(),
        }
    };
    let directed = |o: Ordering| if ascending { o } else { o.reverse() };
    studies.sort_by(|a, b| match key {
        SortKey::Instances => match (a.num_instances, b.num_instances) {
            (Some(x), Some(y)) => directed(x.cmp(&y)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
        _ => directed(text(a).cmp(&text(b))),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn study(name: &str, date: &str, instances: Option<u32>) -> StudySummary {
        StudySummary {
            study_uid: format!("uid-{name}"),
            patient_name: name.into(),
            study_date: date.into(),
            num_instances: instances,
            ..Default::default()
        }
    }

    #[test]
    fn filters_to_query_maps_fields_and_pages() {
        let f = StudyFilters {
            patient_name: "doe".into(),
            patient_id: " P1 ".into(),
            accession: "A9".into(),
            description: "thorax".into(),
            date_from: "2026-10-01".into(),
            date_to: "".into(),
            modalities: " ct, mr  pt".into(),
        };
        let q = f.to_query(2, 25);
        assert_eq!(q.patient_name.as_deref(), Some("doe"));
        assert_eq!(q.patient_id.as_deref(), Some("P1"));
        assert_eq!(q.accession_number.as_deref(), Some("A9"));
        assert_eq!(q.description.as_deref(), Some("thorax"));
        assert_eq!(q.date_from.as_deref(), Some("20261001"));
        assert_eq!(q.date_to, None);
        assert_eq!(q.modalities, vec!["CT", "MR", "PT"]);
        assert_eq!(q.offset, Some(50));
        assert_eq!(q.limit, Some(26));
    }

    #[test]
    fn empty_filters_give_empty_query_fields() {
        let q = StudyFilters::default().to_query(0, 25);
        assert_eq!(q.patient_name, None);
        assert_eq!(q.patient_id, None);
        assert!(q.modalities.is_empty());
        assert_eq!(q.offset, Some(0));
    }

    #[test]
    fn sort_by_date_descending_and_name_case_insensitive() {
        let mut v = vec![
            study("bob", "20240101", None),
            study("Alice", "20250101", None),
            study("carl", "20230101", None),
        ];
        sort_studies(&mut v, SortKey::StudyDate, false);
        let names: Vec<_> = v.iter().map(|s| s.patient_name.as_str()).collect();
        assert_eq!(names, ["Alice", "bob", "carl"]);
        sort_studies(&mut v, SortKey::PatientName, true);
        let names: Vec<_> = v.iter().map(|s| s.patient_name.as_str()).collect();
        assert_eq!(names, ["Alice", "bob", "carl"]);
        sort_studies(&mut v, SortKey::PatientName, false);
        assert_eq!(v[0].patient_name, "carl");
    }

    #[test]
    fn sort_instances_puts_unknown_last() {
        let mut v = vec![
            study("a", "", None),
            study("b", "", Some(5)),
            study("c", "", Some(9)),
        ];
        sort_studies(&mut v, SortKey::Instances, false);
        let names: Vec<_> = v.iter().map(|s| s.patient_name.as_str()).collect();
        assert_eq!(names, ["c", "b", "a"]);
        sort_studies(&mut v, SortKey::Instances, true);
        let names: Vec<_> = v.iter().map(|s| s.patient_name.as_str()).collect();
        assert_eq!(names, ["b", "c", "a"]);
    }
}
