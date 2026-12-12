//! The series panel as a tree: a series that refers to another one (a SEG or a presentation
//! state to the images it was made on, RT structures to their CT, a plan to its structures, a
//! dose to its plan, key images or a report to the images they cite, annotations to their
//! slide) is listed under it, a step to the right.
//!
//! What a series refers to is read from one of its instances by QIDO, asking only for the
//! sequence holding the reference (`includefield`, [`reference_fields`]): the series it names
//! ([`Reference::Series`]), or an instance whose series is then looked up
//! ([`Reference::Instance`]: a plan names its structure set, a dose its plan). A PET or an NM
//! series, which names nothing, goes under the CT (else the MR) of its frame of reference, as
//! its fusion would ([`frame_parent`]; an RT Dose that names no plan too): the frame of
//! reference of each such series is read from its first instance. Pure, tested natively; the
//! panel fetches.

use std::collections::{HashMap, HashSet};

use dicom_dictionary_std::tags;
use oxideviewer_core::json::DicomJson;
use oxideviewer_core::study::SeriesSummary;

/// What a series refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    /// A series, by its UID.
    Series(String),
    /// An instance (SOP Instance UID), whose series is to be found.
    Instance(String),
}

/// The attributes to ask QIDO for, for a series of `modality`, to know what it refers to;
/// `None` for a modality that refers to nothing (images…).
pub fn reference_fields(modality: &str) -> Option<&'static str> {
    match modality.trim().to_ascii_uppercase().as_str() {
        // Referenced Series Sequence.
        "SEG" | "PR" | "ANN" => Some("00081115"),
        // Referenced Frame of Reference Sequence (RT Referenced Study / Series).
        "RTSTRUCT" => Some("30060010"),
        // Referenced Structure Set Sequence.
        "RTPLAN" => Some("300C0060"),
        // Referenced RT Plan Sequence.
        "RTDOSE" => Some("300C0002"),
        // Current Requested Procedure Evidence Sequence.
        "KO" | "SR" => Some("0040A375"),
        _ => None,
    }
}

/// Series Instance UID of every item of a sequence (its `items`).
fn series_in(items: &[DicomJson]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| item.str(tags::SERIES_INSTANCE_UID))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Referenced SOP Instance UID of the first item of a sequence (its `items`) that has one.
fn first_instance_in(items: &[DicomJson]) -> Option<String> {
    items
        .iter()
        .find_map(|item| item.str(tags::REFERENCED_SOP_INSTANCE_UID))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Whether the frame of reference of a series of `modality` is read: the functional series
/// placed under an anatomical one of their frame, and the anatomical ones (CT, MR).
pub fn reads_frame(modality: &str) -> bool {
    matches!(
        modality.trim().to_ascii_uppercase().as_str(),
        "CT" | "MR" | "PT" | "NM" | "RTDOSE"
    )
}

/// The series `child` (a PET, an NM, or an RT Dose that names no plan) goes under: the CT of
/// its study and frame of reference (`frames`: series → Frame of Reference UID), else its MR;
/// among several, the one of more images, then the smaller number (as a fusion's base).
pub fn frame_parent(
    child: &SeriesSummary,
    series: &[SeriesSummary],
    frames: &HashMap<String, String>,
) -> Option<String> {
    if !matches!(
        child.modality.trim().to_ascii_uppercase().as_str(),
        "PT" | "NM" | "RTDOSE"
    ) {
        return None;
    }
    let frame = frames.get(&child.series_uid)?;
    let rank = |m: &str| match m.trim().to_ascii_uppercase().as_str() {
        "CT" => Some(0),
        "MR" => Some(1),
        _ => None,
    };
    series
        .iter()
        .filter(|s| s.study_uid == child.study_uid && s.series_uid != child.series_uid)
        .filter(|s| frames.get(&s.series_uid) == Some(frame))
        .filter_map(|s| Some((rank(&s.modality)?, s)))
        .min_by_key(|(rank, s)| {
            (
                *rank,
                std::cmp::Reverse(s.num_instances.unwrap_or(0)),
                s.series_number.unwrap_or(i32::MAX),
            )
        })
        .map(|(_, s)| s.series_uid.clone())
}

/// The parent of each series: what it refers to (`references`), else the anatomical series
/// of its frame of reference ([`frame_parent`]).
pub fn parents(
    series: &[SeriesSummary],
    references: &HashMap<String, String>,
    frames: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut out = references.clone();
    for s in series {
        if !out.contains_key(&s.series_uid)
            && let Some(p) = frame_parent(s, series, frames)
        {
            out.insert(s.series_uid.clone(), p);
        }
    }
    out
}

/// What an instance of a series of `modality` (QIDO attributes `ds`) refers to: the first
/// series of its study `in_study` says (`in_study` false for a series outside it).
pub fn reference_of(
    modality: &str,
    ds: &DicomJson,
    in_study: impl Fn(&str) -> bool,
) -> Option<Reference> {
    let first_series = |list: Vec<String>| list.into_iter().find(|s| in_study(s));
    match modality.trim().to_ascii_uppercase().as_str() {
        "SEG" | "PR" | "ANN" => {
            first_series(series_in(&ds.sequence(tags::REFERENCED_SERIES_SEQUENCE)))
                .map(Reference::Series)
        }
        "RTSTRUCT" => {
            let series = ds
                .sequence(tags::REFERENCED_FRAME_OF_REFERENCE_SEQUENCE)
                .iter()
                .flat_map(|frame| frame.sequence(tags::RT_REFERENCED_STUDY_SEQUENCE))
                .flat_map(|study| series_in(&study.sequence(tags::RT_REFERENCED_SERIES_SEQUENCE)))
                .collect();
            first_series(series).map(Reference::Series)
        }
        "RTPLAN" => first_instance_in(&ds.sequence(tags::REFERENCED_STRUCTURE_SET_SEQUENCE))
            .map(Reference::Instance),
        "RTDOSE" => first_instance_in(&ds.sequence(tags::REFERENCED_RT_PLAN_SEQUENCE))
            .map(Reference::Instance),
        "KO" | "SR" => {
            let series = ds
                .sequence(tags::CURRENT_REQUESTED_PROCEDURE_EVIDENCE_SEQUENCE)
                .iter()
                .flat_map(|study| series_in(&study.sequence(tags::REFERENCED_SERIES_SEQUENCE)))
                .collect();
            first_series(series).map(Reference::Series)
        }
        _ => None,
    }
}

/// `series` in the panel's order with their depth: each series right after the one it refers
/// to (`parents`: child → parent), its own children after it, in the order of `series`; a
/// series whose parent is not listed (or which would make a loop) stays at the top level,
/// where it was.
pub fn nest(series: &[SeriesSummary], parents: &HashMap<String, String>) -> Vec<(usize, usize)> {
    let index: HashMap<&str, usize> = series
        .iter()
        .enumerate()
        .map(|(i, s)| (s.series_uid.as_str(), i))
        .collect();
    // The parent of each series, when listed, of the same study, and not itself.
    let parent_of = |i: usize| -> Option<usize> {
        let p = *index.get(parents.get(&series[i].series_uid)?.as_str())?;
        (p != i && series[p].study_uid == series[i].study_uid).then_some(p)
    };
    // A series on a loop of references is a root.
    let rooted = |i: usize| -> bool {
        let mut seen = HashSet::from([i]);
        let mut at = i;
        while let Some(p) = parent_of(at) {
            if !seen.insert(p) {
                return false;
            }
            at = p;
        }
        true
    };
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); series.len()];
    let mut roots = Vec::new();
    for i in 0..series.len() {
        match parent_of(i).filter(|_| rooted(i)) {
            Some(p) => children[p].push(i),
            None => roots.push(i),
        }
    }
    let mut out = Vec::with_capacity(series.len());
    fn walk(i: usize, depth: usize, children: &[Vec<usize>], out: &mut Vec<(usize, usize)>) {
        out.push((i, depth));
        for &c in &children[i] {
            walk(c, depth + 1, children, out);
        }
    }
    for r in roots {
        walk(r, 0, &children, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn series(uid: &str, study: &str) -> SeriesSummary {
        SeriesSummary {
            series_uid: uid.into(),
            study_uid: study.into(),
            ..SeriesSummary::default()
        }
    }

    fn uids(list: &[SeriesSummary], nested: &[(usize, usize)]) -> Vec<(String, usize)> {
        nested
            .iter()
            .map(|&(i, d)| (list[i].series_uid.clone(), d))
            .collect()
    }

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(c, p)| (c.to_string(), p.to_string()))
            .collect()
    }

    #[test]
    fn derived_series_go_under_what_they_refer_to() {
        let list = [
            series("seg", "s"),
            series("ct", "s"),
            series("pt", "s"),
            series("dose", "s"),
            series("rt", "s"),
            series("plan", "s"),
            series("ko", "s"),
        ];
        let parents = map(&[
            ("seg", "ct"),
            ("rt", "ct"),
            ("plan", "rt"),
            ("dose", "plan"),
            ("ko", "pt"),
        ]);
        assert_eq!(
            uids(&list, &nest(&list, &parents)),
            [
                ("ct".into(), 0),
                ("seg".into(), 1),
                ("rt".into(), 1),
                ("plan".into(), 2),
                ("dose".into(), 3),
                ("pt".into(), 0),
                ("ko".into(), 1),
            ]
        );
    }

    #[test]
    fn unknown_parents_loops_and_other_studies_stay_at_the_top() {
        let list = [
            series("a", "s"),
            series("b", "s"),
            series("c", "s"),
            series("d", "t"),
            series("e", "s"),
        ];
        let parents = map(&[
            ("a", "b"),
            ("b", "a"),
            ("c", "gone"),
            ("e", "d"),
            ("d", "d"),
        ]);
        assert_eq!(
            uids(&list, &nest(&list, &parents)),
            [
                ("a".into(), 0),
                ("b".into(), 0),
                ("c".into(), 0),
                ("d".into(), 0),
                ("e".into(), 0),
            ]
        );
        assert!(nest(&[], &parents).is_empty());
    }

    fn image(uid: &str, modality: &str, images: u32, number: i32) -> SeriesSummary {
        SeriesSummary {
            series_uid: uid.into(),
            study_uid: "s".into(),
            modality: modality.into(),
            num_instances: Some(images),
            series_number: Some(number),
            ..SeriesSummary::default()
        }
    }

    #[test]
    fn a_pet_goes_under_the_ct_of_its_frame_and_its_seg_under_it() {
        // An IDC PET/CT: the SEG names the PET, the PET names nothing; PET and CT share a frame.
        let list = [
            image("seg", "SEG", 1, 300),
            image("pt", "PT", 300, 3),
            image("ct", "CT", 300, 4),
            image("mr", "MR", 40, 5),
            image("other-ct", "CT", 10, 6),
            image("dose", "RTDOSE", 1, 7),
        ];
        let frames = map(&[
            ("pt", "F"),
            ("ct", "F"),
            ("mr", "F"),
            ("other-ct", "G"),
            ("dose", "F"),
        ]);
        let references = map(&[("seg", "pt")]);
        let all = parents(&list, &references, &frames);
        assert_eq!(all.get("pt").map(String::as_str), Some("ct"));
        assert_eq!(all.get("seg").map(String::as_str), Some("pt"));
        // A dose naming no plan goes under the CT of its frame too; an MR or a CT never.
        assert_eq!(all.get("dose").map(String::as_str), Some("ct"));
        assert!(!all.contains_key("mr") && !all.contains_key("ct"));
        assert_eq!(
            uids(&list, &nest(&list, &all)),
            [
                ("ct".into(), 0),
                ("pt".into(), 1),
                ("seg".into(), 2),
                ("dose".into(), 1),
                ("mr".into(), 0),
                ("other-ct".into(), 0),
            ]
        );
        // Without a CT of its frame, under the MR; without either, at the top.
        let no_ct = [image("pt", "PT", 300, 3), image("mr", "MR", 40, 5)];
        assert_eq!(
            frame_parent(&no_ct[0], &no_ct, &frames).as_deref(),
            Some("mr")
        );
        assert_eq!(frame_parent(&no_ct[0], &no_ct[..1], &frames), None);
        // The CT of more images wins.
        let two = [
            image("pt", "PT", 300, 3),
            image("small", "CT", 2, 1),
            image("big", "CT", 200, 9),
        ];
        let frames = map(&[("pt", "F"), ("small", "F"), ("big", "F")]);
        assert_eq!(frame_parent(&two[0], &two, &frames).as_deref(), Some("big"));
        assert!(reads_frame("pt") && reads_frame("CT") && !reads_frame("SEG"));
    }

    fn ds(value: serde_json::Value) -> DicomJson {
        DicomJson::from_value(value).unwrap()
    }

    fn item_series(uid: &str) -> serde_json::Value {
        json!({"0020000E": {"vr": "UI", "Value": [uid]}})
    }

    #[test]
    fn references_are_read_by_modality() {
        let everywhere = |_: &str| true;
        let seg = ds(json!({"00081115": {"vr": "SQ", "Value": [item_series("ct")]}}));
        assert_eq!(
            reference_of("SEG", &seg, everywhere),
            Some(Reference::Series("ct".into()))
        );
        assert_eq!(reference_fields("seg"), Some("00081115"));
        let rt = ds(json!({"30060010": {"vr": "SQ", "Value": [{
            "30060012": {"vr": "SQ", "Value": [{
                "30060014": {"vr": "SQ", "Value": [item_series("ct")]}
            }]}
        }]}}));
        assert_eq!(
            reference_of("RTSTRUCT", &rt, everywhere),
            Some(Reference::Series("ct".into()))
        );
        let plan = ds(json!({"300C0060": {"vr": "SQ", "Value": [{
            "00081155": {"vr": "UI", "Value": ["rt.1"]}
        }]}}));
        assert_eq!(
            reference_of("RTPLAN", &plan, everywhere),
            Some(Reference::Instance("rt.1".into()))
        );
        let dose = ds(json!({"300C0002": {"vr": "SQ", "Value": [{
            "00081155": {"vr": "UI", "Value": ["plan.1"]}
        }]}}));
        assert_eq!(
            reference_of("RTDOSE", &dose, everywhere),
            Some(Reference::Instance("plan.1".into()))
        );
        // Key images citing another study's series first: the first of its own study.
        let ko = ds(json!({"0040A375": {"vr": "SQ", "Value": [
            {"00081115": {"vr": "SQ", "Value": [item_series("prior")]}},
            {"00081115": {"vr": "SQ", "Value": [item_series("ct"), item_series("pt")]}}
        ]}}));
        assert_eq!(
            reference_of("KO", &ko, |s| s != "prior"),
            Some(Reference::Series("ct".into()))
        );
        // Images refer to nothing; a reference missing from the answer is none.
        assert_eq!(reference_fields("CT"), None);
        assert_eq!(reference_of("CT", &seg, everywhere), None);
        assert_eq!(reference_of("SEG", &ds(json!({})), everywhere), None);
    }
}
