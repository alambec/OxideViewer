//! RT Structure Sets loaded in the workspace: which series each one is drawn
//! on, which structures are hidden or selected, and the pure choices behind
//! opening one (instance, referenced series).

use std::collections::BTreeSet;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::rtstruct::{GeometryReference, RoiStatus, RtStruct, StructureGeometry};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::{InstanceSummary, SeriesSummary};

/// QIDO `includefield` of the instances of an RTSTRUCT series: label, date
/// and time of the structure set (never its contours).
pub const INSTANCE_FIELDS: &str = "30060002,30060008,30060009";

/// Whether a series holds RT Structure Sets.
pub fn is_rtstruct_series(series: &SeriesSummary) -> bool {
    series.modality.eq_ignore_ascii_case("RTSTRUCT")
}

/// Display settings shared by every structure set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RtSettings {
    /// Opacity of the filled region (0: contours only).
    pub fill_opacity: f64,
}

impl Default for RtSettings {
    fn default() -> Self {
        RtSettings { fill_opacity: 0.0 }
    }
}

/// Largest fill opacity offered.
pub const MAX_FILL_OPACITY: f64 = 0.6;

/// One instance of an RTSTRUCT series, for the instance selector.
#[derive(Debug, Clone, PartialEq)]
pub struct RtInstance {
    pub sop_uid: String,
    pub label: String,
    pub date: String,
    pub time: String,
    pub number: Option<i32>,
}

/// The instances of an RTSTRUCT series, newest first (Structure Set Date and
/// Time, then Instance Number).
pub fn order_instances(list: &[InstanceSummary]) -> Vec<RtInstance> {
    use dicom_dictionary_std::tags;
    let mut out: Vec<RtInstance> = list
        .iter()
        .map(|i| RtInstance {
            sop_uid: i.sop_uid.clone(),
            label: i.raw.str(tags::STRUCTURE_SET_LABEL).unwrap_or_default(),
            date: i.raw.str(tags::STRUCTURE_SET_DATE).unwrap_or_default(),
            time: i.raw.str(tags::STRUCTURE_SET_TIME).unwrap_or_default(),
            number: i.instance_number,
        })
        .collect();
    out.sort_by(|a, b| {
        (b.date.as_str(), b.time.as_str(), b.number).cmp(&(
            a.date.as_str(),
            a.time.as_str(),
            a.number,
        ))
    });
    out
}

/// Label of an instance in the selector: its label and date, else its number.
pub fn instance_label(i: &RtInstance) -> String {
    let date = match (i.date.get(0..4), i.date.get(4..6), i.date.get(6..8)) {
        (Some(y), Some(m), Some(d)) => format!("{d}/{m}/{y}"),
        _ => String::new(),
    };
    let time = match (i.time.get(0..2), i.time.get(2..4)) {
        (Some(h), Some(m)) => format!(" {h}:{m}"),
        _ => String::new(),
    };
    let when = format!("{date}{}", if date.is_empty() { "" } else { &time });
    match (i.label.trim(), when.is_empty()) {
        ("", true) => format!(
            "Instance {}",
            i.number.map(|n| n.to_string()).unwrap_or_default()
        ),
        ("", false) => when,
        (label, true) => label.to_string(),
        (label, false) => format!("{label} · {when}"),
    }
}

/// An image series of the study that a structure set may be drawn on.
#[derive(Debug, Clone, PartialEq)]
pub struct RefCandidate {
    pub series_uid: String,
    pub modality: String,
    pub series_number: Option<i32>,
    /// Frame of reference of its images, if known.
    pub frame_of_reference_uid: Option<String>,
    pub images: usize,
}

/// Why no series of the study can show a structure set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefError {
    /// It names series, none of which is in the study, and no image series
    /// shares its frame of reference.
    OutsideStudy,
    /// It names no series of the study and has no frame of reference.
    NoFrameOfReference,
    /// No image series of the study in its frame of reference.
    NoCandidate,
}

impl RefError {
    /// French message (translated by the viewer).
    pub fn message(self) -> &'static str {
        match self {
            RefError::OutsideStudy => "La série de référence du RTSTRUCT n'est pas dans l'étude",
            RefError::NoFrameOfReference => "Le RTSTRUCT n'a ni série de référence ni repère",
            RefError::NoCandidate => "Aucune série d'images dans le repère du RTSTRUCT",
        }
    }
}

/// The image series a structure set is drawn on: a series it names, else
/// the series holding an image it references (`contains(series, sop)`),
/// else the best series of its frame of reference (CT, then MR, then any;
/// more images; smaller number). Never a series of another frame.
pub fn reference_series(
    rt: &RtStruct,
    candidates: &[RefCandidate],
    contains: impl Fn(&str, &str) -> bool,
) -> Result<String, RefError> {
    if let Some(named) = rt
        .referenced_series
        .iter()
        .find(|uid| candidates.iter().any(|c| &c.series_uid == *uid))
    {
        return Ok(named.clone());
    }
    if let Some(c) = candidates.iter().find(|c| {
        rt.referenced_instances
            .iter()
            .any(|sop| contains(&c.series_uid, sop))
    }) {
        return Ok(c.series_uid.clone());
    }
    let frames: Vec<&str> = rt
        .frame_of_reference_uids
        .iter()
        .map(String::as_str)
        .chain(
            rt.rois
                .iter()
                .filter_map(|r| r.frame_of_reference_uid.as_deref()),
        )
        .filter(|f| !f.is_empty())
        .collect();
    if frames.is_empty() {
        return Err(if rt.referenced_series.is_empty() {
            RefError::NoFrameOfReference
        } else {
            RefError::OutsideStudy
        });
    }
    let rank = |m: &str| match m.to_ascii_uppercase().as_str() {
        "CT" => 0,
        "MR" => 1,
        _ => 2,
    };
    candidates
        .iter()
        .filter(|c| {
            c.frame_of_reference_uid
                .as_deref()
                .is_some_and(|f| frames.contains(&f))
        })
        .min_by(|a, b| {
            rank(&a.modality)
                .cmp(&rank(&b.modality))
                .then(b.images.cmp(&a.images))
                .then(
                    a.series_number
                        .unwrap_or(i32::MAX)
                        .cmp(&b.series_number.unwrap_or(i32::MAX)),
                )
        })
        .map(|c| c.series_uid.clone())
        .ok_or(if rt.referenced_series.is_empty() {
            RefError::NoCandidate
        } else {
            RefError::OutsideStudy
        })
}

/// What a stack says about the geometry structures are drawn on: frame of
/// reference, normal of the first image, mean distance between slices.
pub fn geometry_reference(stack: &ImageStack) -> GeometryReference {
    let planes: Vec<_> = (0..stack.len()).filter_map(|i| stack.plane(i)).collect();
    let normal = planes.first().map(|p| p.normal());
    // Mean distance between slices, whatever their order.
    let spacing = match normal {
        Some(n) if planes.len() > 1 => {
            let (lo, hi) = planes
                .iter()
                .map(|p| p.position.dot(n))
                .fold((f64::MAX, f64::MIN), |(lo, hi), d| (lo.min(d), hi.max(d)));
            Some((hi - lo) / (planes.len() - 1) as f64).filter(|s| *s > 1e-6)
        }
        _ => planes
            .first()
            .and_then(|p| p.slice_thickness)
            .filter(|t| *t > 0.0),
    };
    GeometryReference {
        frame_of_reference_uid: stack
            .instances
            .first()
            .and_then(|m| m.frame_of_reference_uid.clone())
            .filter(|f| !f.is_empty()),
        normal,
        spacing,
    }
}

/// A structure set drawn on its referenced series.
#[derive(Clone)]
pub struct StructureSet {
    pub sop_uid: String,
    pub rt_series_uid: String,
    /// The image series it is drawn on.
    pub referenced_series: String,
    /// Header and structures, without the contour points.
    pub header: Arc<RtStruct>,
    pub geometry: Arc<StructureGeometry>,
    /// Instances of its series, newest first (instance selector).
    pub instances: Arc<Vec<RtInstance>>,
    /// Numbers of the hidden structures.
    pub hidden: RwSignal<BTreeSet<i32>>,
    /// Number of the selected structure.
    pub selected: RwSignal<Option<i32>>,
}

impl PartialEq for StructureSet {
    fn eq(&self, other: &Self) -> bool {
        self.sop_uid == other.sop_uid
    }
}

impl StructureSet {
    /// Tracked: whether structure `roi` is shown.
    pub fn is_shown(&self, roi: i32) -> bool {
        self.hidden.with(|h| !h.contains(&roi))
    }

    pub fn toggle(&self, roi: i32) {
        self.hidden.update(|h| {
            if !h.remove(&roi) {
                h.insert(roi);
            }
        });
    }

    /// Numbers of the structures that can be drawn (`RoiStatus::Shown`).
    pub fn drawable(&self) -> Vec<i32> {
        self.geometry
            .rois
            .iter()
            .filter(|r| r.status == RoiStatus::Shown)
            .map(|r| r.number)
            .collect()
    }

    /// Hides every drawable structure (« Tout masquer »).
    pub fn hide_all(&self) {
        let all = self.drawable();
        self.hidden.update(|h| h.extend(all));
    }

    /// Shows every structure (« Tout montrer »).
    pub fn show_all(&self) {
        self.hidden.update(BTreeSet::clear);
    }

    /// Tracked: whether every drawable structure is shown.
    pub fn all_shown(&self) -> bool {
        let all = self.drawable();
        self.hidden.with(|h| all.iter().all(|n| !h.contains(n)))
    }

    /// Tracked: whether every drawable structure is hidden.
    pub fn all_hidden(&self) -> bool {
        let all = self.drawable();
        self.hidden.with(|h| all.iter().all(|n| h.contains(n)))
    }

    /// Where opening the set takes the view (`StructureGeometry::middle_point`).
    pub fn middle_point(&self) -> Option<(Vec3, Vec3)> {
        self.geometry.middle_point()
    }
}

/// The structure sets of the workspace (`Copy`, created under the
/// workspace's owner like the series stores).
#[derive(Clone, Copy)]
pub struct StructureSets {
    sets: RwSignal<Vec<StructureSet>>,
    settings: RwSignal<RtSettings>,
}

impl StructureSets {
    pub fn new() -> StructureSets {
        StructureSets {
            sets: RwSignal::new(Vec::new()),
            settings: RwSignal::new(RtSettings::default()),
        }
    }

    /// Every loaded set, in loading order (tracked).
    pub fn sets(&self) -> RwSignal<Vec<StructureSet>> {
        self.sets
    }

    pub fn settings(&self) -> RwSignal<RtSettings> {
        self.settings
    }

    /// Tracked: the sets drawn on `series_uid`.
    pub fn for_series(&self, series_uid: &str) -> Vec<StructureSet> {
        self.sets.with(|list| {
            list.iter()
                .filter(|s| s.referenced_series == series_uid)
                .cloned()
                .collect()
        })
    }

    /// Tracked: the sets drawn in a cell showing `source` (an image series,
    /// the source of an MPR plane) with the PET `fused` fused onto it: those
    /// of the series, then those made on the PET (drawn over the series as a
    /// SEG made on the PET is).
    pub fn for_cell(&self, source: &str, fused: Option<&str>) -> Vec<StructureSet> {
        self.sets.with(|list| {
            drawn_in_cell(list, source, fused)
                .into_iter()
                .cloned()
                .collect()
        })
    }

    /// Untracked: the set of instance `sop_uid`, if loaded.
    pub fn get(&self, sop_uid: &str) -> Option<StructureSet> {
        self.sets
            .try_with_untracked(|list| list.iter().find(|s| s.sop_uid == sop_uid).cloned())
            .flatten()
    }

    /// Adds `set`, replacing another instance of the same RTSTRUCT series
    /// (one instance of a series shown at a time).
    pub fn insert(&self, set: StructureSet) {
        self.sets.update(|list| {
            if let Some(i) = list
                .iter()
                .position(|s| s.rt_series_uid == set.rt_series_uid || s.sop_uid == set.sop_uid)
            {
                list[i] = set;
            } else {
                list.push(set);
            }
        });
    }

    pub fn remove(&self, sop_uid: &str) {
        self.sets
            .update(|list| list.retain(|s| s.sop_uid != sop_uid));
    }
}

/// The sets of `list` drawn in a cell showing `source` with the PET `fused`
/// fused onto it: those of `source` first, then those of the PET.
pub fn drawn_in_cell<'a>(
    list: &'a [StructureSet],
    source: &str,
    fused: Option<&str>,
) -> Vec<&'a StructureSet> {
    let fused = fused.filter(|f| *f != source);
    let on = |series: &str| {
        list.iter()
            .filter(|s| s.referenced_series == series)
            .collect::<Vec<_>>()
    };
    let mut drawn = on(source);
    drawn.extend(fused.map(on).unwrap_or_default());
    drawn
}

impl Default for StructureSets {
    fn default() -> Self {
        StructureSets::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::rtstruct::Roi;
    use serde_json::json;

    fn candidate(
        uid: &str,
        modality: &str,
        frame: &str,
        images: usize,
        number: i32,
    ) -> RefCandidate {
        RefCandidate {
            series_uid: uid.into(),
            modality: modality.into(),
            series_number: Some(number),
            frame_of_reference_uid: Some(frame.into()).filter(|f: &String| !f.is_empty()),
            images,
        }
    }

    fn rt(series: &[&str], instances: &[&str], frames: &[&str]) -> RtStruct {
        RtStruct {
            referenced_series: series.iter().map(|s| s.to_string()).collect(),
            referenced_instances: instances.iter().map(|s| s.to_string()).collect(),
            frame_of_reference_uids: frames.iter().map(|s| s.to_string()).collect(),
            ..RtStruct::default()
        }
    }

    fn none(_: &str, _: &str) -> bool {
        false
    }

    #[test]
    fn explicit_series_reference_wins() {
        let list = [
            candidate("MR", "MR", "F", 30, 1),
            candidate("CT", "CT", "F", 64, 2),
        ];
        assert_eq!(
            reference_series(&rt(&["MR"], &[], &["F"]), &list, none),
            Ok("MR".into())
        );
    }

    #[test]
    fn referenced_instances_find_the_series() {
        let list = [
            candidate("A", "CT", "F", 64, 1),
            candidate("B", "CT", "F", 64, 2),
        ];
        let found = reference_series(&rt(&[], &["I9"], &["F"]), &list, |series, sop| {
            series == "B" && sop == "I9"
        });
        assert_eq!(found, Ok("B".into()));
    }

    #[test]
    fn frame_of_reference_falls_back_to_ct_then_mr() {
        let list = [
            candidate("PT", "PT", "F", 100, 1),
            candidate("MR", "MR", "F", 100, 2),
            candidate("CT small", "CT", "F", 10, 3),
            candidate("CT", "CT", "F", 64, 4),
            candidate("CT other", "CT", "G", 300, 5),
        ];
        assert_eq!(
            reference_series(&rt(&[], &[], &["F"]), &list, none),
            Ok("CT".into())
        );
        assert_eq!(
            reference_series(&rt(&[], &[], &["F"]), &list[..2], none),
            Ok("MR".into())
        );
        // The frame of a structure counts when the set lists none.
        let mut by_roi = rt(&[], &[], &[]);
        by_roi.rois.push(Roi {
            frame_of_reference_uid: Some("G".into()),
            ..Roi::default()
        });
        assert_eq!(
            reference_series(&by_roi, &list, none),
            Ok("CT other".into())
        );
    }

    #[test]
    fn reference_outside_the_study_is_refused() {
        let list = [candidate("CT", "CT", "G", 64, 1)];
        assert_eq!(
            reference_series(&rt(&["X"], &[], &["F"]), &list, none),
            Err(RefError::OutsideStudy)
        );
        assert_eq!(
            reference_series(&rt(&[], &[], &["F"]), &list, none),
            Err(RefError::NoCandidate)
        );
        assert_eq!(
            reference_series(&rt(&[], &[], &[]), &list, none),
            Err(RefError::NoFrameOfReference)
        );
        // No frame on the candidates: never a match.
        let unknown = [candidate("CT", "CT", "", 64, 1)];
        assert_eq!(
            reference_series(&rt(&[], &[], &["F"]), &unknown, none),
            Err(RefError::NoCandidate)
        );
    }

    fn roi_geometry(number: i32, status: RoiStatus) -> oxideviewer_core::rtstruct::RoiGeometry {
        oxideviewer_core::rtstruct::RoiGeometry {
            number,
            name: format!("ROI {number}"),
            color: [255, 0, 0],
            interpreted_type: None,
            status,
            planes: Vec::new(),
            lines: Vec::new(),
            points: Vec::new(),
            half_thickness: 0.0,
            bounds: None,
        }
    }

    fn set_of(rois: Vec<oxideviewer_core::rtstruct::RoiGeometry>) -> StructureSet {
        StructureSet {
            sop_uid: "RT".into(),
            rt_series_uid: "RTS".into(),
            referenced_series: "CT".into(),
            header: Arc::new(RtStruct::default()),
            geometry: Arc::new(StructureGeometry {
                rois,
                ..StructureGeometry::default()
            }),
            instances: Arc::new(Vec::new()),
            hidden: RwSignal::new(BTreeSet::new()),
            selected: RwSignal::new(None),
        }
    }

    fn set_on(sop: &str, series: &str) -> StructureSet {
        StructureSet {
            sop_uid: sop.into(),
            referenced_series: series.into(),
            ..set_of(Vec::new())
        }
    }

    #[test]
    fn a_cell_draws_the_sets_of_its_series_then_of_its_fused_pet() {
        let list = [
            set_on("A", "PT"),
            set_on("B", "CT"),
            set_on("C", "MR"),
            set_on("D", "CT"),
        ];
        let sops = |source: &str, fused: Option<&str>| -> Vec<String> {
            drawn_in_cell(&list, source, fused)
                .iter()
                .map(|s| s.sop_uid.clone())
                .collect()
        };
        assert_eq!(sops("CT", None), ["B", "D"]);
        assert_eq!(sops("CT", Some("PT")), ["B", "D", "A"]);
        // A PET shown alone draws its own sets once.
        assert_eq!(sops("PT", Some("PT")), ["A"]);
        assert_eq!(sops("MR", Some("OTHER")), ["C"]);
    }

    #[test]
    fn hide_all_and_show_all_act_on_the_drawable_structures() {
        let set = set_of(vec![
            roi_geometry(1, RoiStatus::Shown),
            roi_geometry(2, RoiStatus::Shown),
            roi_geometry(7, RoiStatus::OtherFrame),
        ]);
        assert!(set.all_shown());
        assert!(!set.all_hidden());
        set.toggle(2);
        assert!(!set.all_shown() && !set.all_hidden());
        set.hide_all();
        assert!(set.all_hidden());
        // Only the structures that can be drawn are hidden.
        assert_eq!(set.hidden.get_untracked(), BTreeSet::from([1, 2]));
        assert!(!set.is_shown(1));
        set.show_all();
        assert!(set.all_shown());
        assert!(set.hidden.get_untracked().is_empty());
    }

    #[test]
    fn newest_structure_set_first() {
        let summary = |sop: &str, date: &str, time: &str, n: i32| InstanceSummary {
            sop_uid: sop.into(),
            instance_number: Some(n),
            raw: DicomJson::from_value(json!({
                "30060002": {"vr": "SH", "Value": [format!("Plan {n}")]},
                "30060008": {"vr": "DA", "Value": [date]},
                "30060009": {"vr": "TM", "Value": [time]},
            }))
            .unwrap(),
        };
        let list = [
            summary("old", "20261101", "120000", 1),
            summary("new", "20261103", "090000", 2),
            summary("same day", "20261101", "130000", 3),
        ];
        let order: Vec<String> = order_instances(&list)
            .into_iter()
            .map(|i| i.sop_uid)
            .collect();
        assert_eq!(order, ["new", "same day", "old"]);
        assert_eq!(
            instance_label(&order_instances(&list)[0]),
            "Plan 2 · 03/11/2026 09:00"
        );
        let bare = RtInstance {
            sop_uid: "x".into(),
            label: String::new(),
            date: String::new(),
            time: String::new(),
            number: Some(4),
        };
        assert_eq!(instance_label(&bare), "Instance 4");
    }

    #[test]
    fn geometry_reference_of_an_axial_stack() {
        let instance = |sop: &str, z: f64| {
            oxideviewer_core::study::InstanceMeta::from_json(
                &DicomJson::from_value(json!({
                    "0020000D": {"vr": "UI", "Value": ["S"]},
                    "0020000E": {"vr": "UI", "Value": ["SE"]},
                    "00080018": {"vr": "UI", "Value": [sop]},
                    "00200052": {"vr": "UI", "Value": ["F"]},
                    "00280010": {"vr": "US", "Value": [4]},
                    "00280011": {"vr": "US", "Value": [4]},
                    "00280002": {"vr": "US", "Value": [1]},
                    "00280004": {"vr": "CS", "Value": ["MONOCHROME2"]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00280101": {"vr": "US", "Value": [16]},
                    "00280102": {"vr": "US", "Value": [15]},
                    "00280103": {"vr": "US", "Value": [1]},
                    "00200032": {"vr": "DS", "Value": [0.0, 0.0, z]},
                    "00200037": {"vr": "DS", "Value": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]},
                    "00280030": {"vr": "DS", "Value": [1.0, 1.0]},
                }))
                .unwrap(),
            )
            .unwrap()
        };
        let stack = ImageStack::from_series(vec![
            instance("a", 4.0),
            instance("b", 0.0),
            instance("c", 2.0),
        ]);
        let reference = geometry_reference(&stack);
        assert_eq!(reference.frame_of_reference_uid.as_deref(), Some("F"));
        assert_eq!(reference.normal, Some(Vec3::new(0.0, 0.0, 1.0)));
        assert_eq!(reference.spacing, Some(2.0));
    }
}
