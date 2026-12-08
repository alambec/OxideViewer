//! Comparison with prior studies (BF-06): whether two studies are of one
//! patient, which series of a prior matches a series of the current study,
//! how the slices of two series without a common frame of reference follow
//! each other once the reader links them, which study each measurement
//! belongs to, and how a cell names its study. Pure: the viewer gives what
//! it has (QIDO rows, WADO metadata, stacks, annotations) and keeps the
//! words; dates are formatted here in the order of its language.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use dicom_dictionary_std::tags;

use crate::annotation::Annotation;
use crate::geometry::Vec3;
use crate::reference::{are_parallel, nearest_parallel_slice};
use crate::stack::ImageStack;
use crate::study::{InstanceMeta, SeriesSummary, StudySummary, is_localizer};

// --- Patient identity ------------------------------------------------------

/// What identifies a patient across studies.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PatientKey {
    /// Patient ID (0010,0020).
    pub id: String,
    /// Issuer of Patient ID (0010,0021), empty when unknown.
    pub issuer: String,
    /// Patient's Name (0010,0010), its alphabetic group.
    pub name: String,
}

impl PatientKey {
    /// The patient of a QIDO study row.
    pub fn of_study(study: &StudySummary) -> PatientKey {
        PatientKey {
            id: study.patient_id.clone(),
            issuer: study.issuer_of_patient_id.clone(),
            name: study.patient_name.clone(),
        }
    }

    /// The patient of an instance's WADO metadata, which may give the
    /// issuer a QIDO row withholds (the IDC proxy).
    pub fn of_instance(meta: &InstanceMeta) -> PatientKey {
        PatientKey {
            id: meta.raw.str(tags::PATIENT_ID).unwrap_or_default(),
            issuer: meta.issuer_of_patient_id(),
            name: meta.raw.str(tags::PATIENT_NAME).unwrap_or_default(),
        }
    }
}

/// Whether two studies are of one patient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatientMatch {
    /// Same Patient ID, same issuer when both give one, same name (or a
    /// name missing on one side).
    Same,
    /// Same Patient ID and issuer but another name: opened with a
    /// permanent warning.
    NameDiffers,
    /// Another Patient ID, or another issuer: never opened together.
    Different,
    /// A Patient ID is missing: cannot be compared, never opened together.
    Unknown,
}

/// A value without its padding: LO and PN values may carry leading and
/// trailing spaces that are not significant (PS3.5 6.2), some writers pad
/// with NUL.
fn unpadded(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\0')
}

/// A Patient's Name for comparison: its alphabetic group, without case,
/// each component with its spaces collapsed, trailing empty components
/// dropped (`Doe^Jane^^^` = `DOE^JANE`).
fn normalized_name(name: &str) -> String {
    let alphabetic = name.split('=').next().unwrap_or_default();
    let mut components: Vec<String> = alphabetic
        .split('^')
        .map(|c| {
            c.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_uppercase()
        })
        .collect();
    while components.last().is_some_and(String::is_empty) {
        components.pop();
    }
    components.join("^")
}

/// Compares two patients (BF-06, task 0): Patient IDs exactly (padding
/// aside, case kept: a server matching without case does not bring in
/// another patient), issuers when both give one, then names normalised.
pub fn patient_match(a: &PatientKey, b: &PatientKey) -> PatientMatch {
    let (id_a, id_b) = (unpadded(&a.id), unpadded(&b.id));
    if id_a.is_empty() || id_b.is_empty() {
        return PatientMatch::Unknown;
    }
    let (issuer_a, issuer_b) = (unpadded(&a.issuer), unpadded(&b.issuer));
    if id_a != id_b || (!issuer_a.is_empty() && !issuer_b.is_empty() && issuer_a != issuer_b) {
        return PatientMatch::Different;
    }
    let (name_a, name_b) = (normalized_name(&a.name), normalized_name(&b.name));
    if !name_a.is_empty() && !name_b.is_empty() && name_a != name_b {
        PatientMatch::NameDiffers
    } else {
        PatientMatch::Same
    }
}

// --- Series matching -------------------------------------------------------

/// What `match_series` weighs of a series.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SeriesFacts {
    pub modality: String,
    pub description: String,
    /// Normal of its images, `None` without geometry (or stack not loaded).
    pub normal: Option<Vec3>,
    /// Slice Thickness in mm, when known.
    pub thickness: Option<f64>,
    pub number: Option<i32>,
    /// A series of localizers only (a scout series).
    pub localizer_only: bool,
}

impl SeriesFacts {
    /// Facts of a series from its QIDO row and, when loaded, its stack:
    /// normal and thickness of its middle slice (else of its first slice
    /// with geometry), whether it holds localizers only; the modality of
    /// the stack when the row lacks one.
    pub fn of(summary: &SeriesSummary, stack: Option<&ImageStack>) -> SeriesFacts {
        let stack = stack.filter(|s| !s.is_empty());
        let plane = stack.and_then(|s| {
            s.plane(s.len() / 2)
                .or_else(|| (0..s.len()).find_map(|i| s.plane(i)))
        });
        let modality = match unpadded(&summary.modality) {
            "" => stack
                .and_then(|s| s.meta(0).raw.str(tags::MODALITY))
                .unwrap_or_default(),
            m => m.to_owned(),
        };
        SeriesFacts {
            modality,
            description: summary.description.clone(),
            normal: plane.map(|p| p.normal()).filter(|n| usable(*n)),
            thickness: plane
                .and_then(|p| p.slice_thickness)
                .filter(|t| t.is_finite() && *t > 0.0),
            number: summary.series_number,
            localizer_only: stack.is_some_and(|s| s.instances.iter().all(is_localizer)),
        }
    }
}

/// A finite, non-zero vector.
fn usable(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite() && v.norm() > 1e-9
}

/// The words of a description: lower case, split on anything that is not
/// a letter or a digit.
fn words(description: &str) -> Vec<String> {
    description
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// How a candidate ranks: greater is better, then the earliest listed.
#[derive(Debug, Clone, Copy)]
struct Rank {
    same_description: bool,
    common_words: usize,
    /// |Δ thickness| in µm, `None` when either is unknown.
    thickness: Option<u64>,
    /// |Δ series number|, `None` when either is unknown.
    number: Option<u64>,
}

/// Closer known values first, unknown last.
fn closer(a: Option<u64>, b: Option<u64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => b.cmp(&a),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

impl Rank {
    fn better(&self, other: &Rank) -> Ordering {
        self.same_description
            .cmp(&other.same_description)
            .then(self.common_words.cmp(&other.common_words))
            .then(closer(self.thickness, other.thickness))
            .then(closer(self.number, other.number))
    }
}

/// Index of the series of `candidates` (a prior's) that best matches
/// `current` (BF-06, decision 2). A candidate has the same modality (case
/// and padding aside), is no scout series, and its images are parallel to
/// the current's (`PARALLEL_COS`, either sense) — or, for projection
/// images, neither has a normal: a candidate without geometry never
/// matches a series with one, so the caller gives the stacks of the
/// candidates of the same modality. Among them: the same normalised
/// description, then the most words in common, then the closest thickness,
/// then the closest series number, then the first listed.
pub fn match_series(current: &SeriesFacts, candidates: &[SeriesFacts]) -> Option<usize> {
    let modality = unpadded(&current.modality);
    if modality.is_empty() {
        return None;
    }
    let current_words = words(&current.description);
    let current_set: BTreeSet<&String> = current_words.iter().collect();
    let mut best: Option<(usize, Rank)> = None;
    for (index, candidate) in candidates.iter().enumerate() {
        let parallel = match (current.normal, candidate.normal) {
            (Some(a), Some(b)) => usable(a) && usable(b) && are_parallel(a, b),
            (None, None) => true,
            _ => false,
        };
        if candidate.localizer_only
            || !parallel
            || !unpadded(&candidate.modality).eq_ignore_ascii_case(modality)
        {
            continue;
        }
        let candidate_words = words(&candidate.description);
        let candidate_set: BTreeSet<&String> = candidate_words.iter().collect();
        let delta = |a: Option<f64>, b: Option<f64>| {
            let d = (a? - b?).abs() * 1000.0;
            d.is_finite().then(|| d.round() as u64)
        };
        let rank = Rank {
            same_description: !current_words.is_empty() && current_words == candidate_words,
            common_words: current_set.intersection(&candidate_set).count(),
            thickness: delta(current.thickness, candidate.thickness),
            number: current
                .number
                .zip(candidate.number)
                .map(|(a, b)| (i64::from(a) - i64::from(b)).unsigned_abs()),
        };
        if best
            .as_ref()
            .is_none_or(|(_, b)| rank.better(b) == Ordering::Greater)
        {
            best = Some((index, rank));
        }
    }
    best.map(|(index, _)| index)
}

// --- Slices linked by position ---------------------------------------------

/// Where a shown slice lies: the centre of its image and its normal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlicePlace {
    pub centre: Vec3,
    pub normal: Vec3,
}

impl SlicePlace {
    /// Slice `slice` of `stack`: the centre of its image as the slice
    /// synchronisation takes it (pixel `(columns / 2, rows / 2)`), its
    /// normal; `None` without geometry or out of the stack.
    pub fn of(stack: &ImageStack, slice: usize) -> Option<SlicePlace> {
        let plane = stack.plane(slice)?;
        let centre = match &stack.meta(slice).pixel {
            Some(p) => plane.pixel_to_world(f64::from(p.columns) / 2.0, f64::from(p.rows) / 2.0),
            None => plane.position,
        };
        let place = SlicePlace {
            centre,
            normal: plane.normal(),
        };
        place.is_usable().then_some(place)
    }

    fn is_usable(&self) -> bool {
        let c = self.centre;
        c.x.is_finite() && c.y.is_finite() && c.z.is_finite() && usable(self.normal)
    }
}

/// Slices of two series kept in step by position although their frames of
/// reference differ, after the reader linked them on two slices showing the
/// same anatomy (« Synchroniser ici », BF-06 decision 3): a translation,
/// never a registration. Lives in the workspace, never stored.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncLink {
    pub a: String,
    pub b: String,
    /// Centre of the linked slice of `a` minus that of `b`, in mm.
    pub offset: Vec3,
}

impl SyncLink {
    /// Links series `a` shown at `at_a` with series `b` shown at `at_b`;
    /// `None` for one series, places without geometry, or images that are
    /// not parallel. Made again from the shown slices when one side moves
    /// alone (Shift + wheel), which sets the new offset.
    pub fn new(a: &str, at_a: SlicePlace, b: &str, at_b: SlicePlace) -> Option<SyncLink> {
        (a != b && at_a.is_usable() && at_b.is_usable() && are_parallel(at_a.normal, at_b.normal))
            .then(|| SyncLink {
                a: a.to_owned(),
                b: b.to_owned(),
                offset: at_a.centre - at_b.centre,
            })
    }

    /// Whether `series` is one of the two linked series.
    pub fn involves(&self, series: &str) -> bool {
        self.a == series || self.b == series
    }

    /// The other series of the link, `None` when `series` is not linked.
    pub fn other(&self, series: &str) -> Option<&str> {
        if series == self.a {
            Some(&self.b)
        } else if series == self.b {
            Some(&self.a)
        } else {
            None
        }
    }

    /// The offset along `normal` in mm, signed (`a` minus `b`; 0 for a zero
    /// normal): what the cells show (« décalage −40,0 mm »).
    pub fn offset_along(&self, normal: Vec3) -> f64 {
        self.offset.dot(normal.normalized())
    }
}

/// The slice of `to` (the other series of the link) facing slice `from` of
/// the linked series `from_series`: the image of `to` parallel to it
/// closest to its centre moved by the link's offset
/// (`nearest_parallel_slice`; the nearest end past the stack). `None` when
/// `from_series` is not linked, `from` has no usable geometry, or no image
/// of `to` is parallel.
pub fn linked_slice(
    link: &SyncLink,
    from_series: &str,
    from: SlicePlace,
    to: &ImageStack,
) -> Option<usize> {
    if !from.is_usable() {
        return None;
    }
    let point = if from_series == link.a {
        from.centre - link.offset
    } else if from_series == link.b {
        from.centre + link.offset
    } else {
        return None;
    };
    nearest_parallel_slice(to, from.normal, point)
}

// --- Grouping by study -----------------------------------------------------

/// Items of one study, in their order.
#[derive(Debug, Clone, PartialEq)]
pub struct StudyGroup<'a, T> {
    /// `None` for the items whose study is unknown.
    pub study_uid: Option<String>,
    pub items: Vec<&'a T>,
}

/// Groups `items` by study (one measurement report, one KO series, one
/// draft per study): groups in the order their first item comes, items in
/// their order; the items `study_of` cannot place make one group of `None`.
pub fn group_by_study<'a, T: 'a>(
    items: impl IntoIterator<Item = &'a T>,
    study_of: impl Fn(&T) -> Option<String>,
) -> Vec<StudyGroup<'a, T>> {
    let mut groups: Vec<StudyGroup<'a, T>> = Vec::new();
    for item in items {
        let study = study_of(item);
        match groups.iter_mut().find(|g| g.study_uid == study) {
            Some(group) => group.items.push(item),
            None => groups.push(StudyGroup {
                study_uid: study,
                items: vec![item],
            }),
        }
    }
    groups
}

/// Study of an annotation: its own `study_uid`, else the study of its
/// series as the caller resolves it (`OpenStudies::study_of`, a store's
/// study), else that of the base series of its MPR plane (`mpr_plane`, or
/// the `mpr:<plane>:<base>` pseudo-UID).
pub fn annotation_study(
    annotation: &Annotation,
    study_of_series: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    if let Some(study) = annotation
        .study_uid
        .as_deref()
        .map(unpadded)
        .filter(|s| !s.is_empty())
    {
        return Some(study.to_owned());
    }
    study_of_series(&annotation.series_uid)
        .or_else(|| {
            let base = &annotation.mpr_plane.as_ref()?.base_series_uid;
            study_of_series(base)
        })
        .or_else(|| {
            let (_, base) = annotation
                .series_uid
                .strip_prefix("mpr:")?
                .rsplit_once(':')?;
            study_of_series(base)
        })
        .filter(|s| !s.is_empty())
}

// --- Study label -----------------------------------------------------------

/// A Study Date (DA, `YYYYMMDD`), ordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StudyDate {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

/// How a language writes a date (the viewer picks one per language).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateFormat {
    /// `30/10/2025`.
    DayMonthYearSlash,
    /// `30.10.2025`.
    DayMonthYearDot,
    /// `2025-10-30`.
    Iso,
}

impl StudyDate {
    /// A DA value of 8 digits (padding aside) naming a real day, else `None`.
    pub fn parse(da: &str) -> Option<StudyDate> {
        let da = unpadded(da);
        if da.len() != 8 || !da.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let year: u16 = da[0..4].parse().ok()?;
        let month: u8 = da[4..6].parse().ok()?;
        let day: u8 = da[6..8].parse().ok()?;
        let leap =
            (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        (year >= 1 && (1..=days).contains(&day)).then_some(StudyDate { year, month, day })
    }

    pub fn format(self, format: DateFormat) -> String {
        let StudyDate { year, month, day } = self;
        match format {
            DateFormat::DayMonthYearSlash => format!("{day:02}/{month:02}/{year:04}"),
            DateFormat::DayMonthYearDot => format!("{day:02}.{month:02}.{year:04}"),
            DateFormat::Iso => format!("{year:04}-{month:02}-{day:02}"),
        }
    }
}

/// Role of an open study, as its cells name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudyRole {
    /// The first study of the address (« Courant »).
    Current,
    /// Another study dated before the current (« Antérieur · date »).
    Prior,
    /// Another study dated the same day or later, or undated on either
    /// side (« Autre examen · date »): never called prior.
    Other,
}

/// What a cell's badge says of its study; the viewer words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudyLabel {
    pub role: StudyRole,
    pub date: Option<StudyDate>,
}

/// The label of `study` in a workspace whose current study is `current`
/// (BF-06 decision 1: the role follows the address, the word the dates).
pub fn study_label(study: &StudySummary, current: &StudySummary) -> StudyLabel {
    let date = StudyDate::parse(&study.study_date);
    let role = if study.study_uid == current.study_uid {
        StudyRole::Current
    } else {
        match (date, StudyDate::parse(&current.study_date)) {
            (Some(d), Some(c)) if d < c => StudyRole::Prior,
            _ => StudyRole::Other,
        }
    };
    StudyLabel { role, date }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::DicomJson;
    use serde_json::{Value, json};

    fn key(id: &str, issuer: &str, name: &str) -> PatientKey {
        PatientKey {
            id: id.into(),
            issuer: issuer.into(),
            name: name.into(),
        }
    }

    // --- Patient identity -------------------------------------------------

    #[test]
    fn same_id_and_issuer_is_the_same_patient() {
        assert_eq!(
            patient_match(
                &key("OXV-1", "HOSP", "DOE^JANE"),
                &key("OXV-1", "HOSP", "DOE^JANE")
            ),
            PatientMatch::Same
        );
    }

    #[test]
    fn different_id_is_another_patient() {
        assert_eq!(
            patient_match(&key("OXV-1", "", "DOE^JANE"), &key("OXV-2", "", "DOE^JANE")),
            PatientMatch::Different
        );
    }

    #[test]
    fn same_id_different_issuer_is_another_patient() {
        assert_eq!(
            patient_match(&key("123", "HOSP-A", "DOE"), &key("123", "HOSP-B", "DOE")),
            PatientMatch::Different
        );
        // Even when the names differ too: the issuer decides first.
        assert_eq!(
            patient_match(&key("123", "HOSP-A", "DOE"), &key("123", "HOSP-B", "ROE")),
            PatientMatch::Different
        );
    }

    #[test]
    fn issuer_missing_on_one_side_compares_ids_only() {
        assert_eq!(
            patient_match(&key("123", "HOSP-A", "DOE"), &key("123", "", "DOE")),
            PatientMatch::Same
        );
        assert_eq!(
            patient_match(&key("123", "  ", "DOE"), &key("123", "HOSP-A", "DOE")),
            PatientMatch::Same
        );
        assert_eq!(
            patient_match(&key("123", "HOSP-A", "DOE"), &key("124", "", "DOE")),
            PatientMatch::Different
        );
    }

    #[test]
    fn empty_patient_id_is_unknown() {
        assert_eq!(
            patient_match(&key("", "", "DOE"), &key("", "", "DOE")),
            PatientMatch::Unknown
        );
        assert_eq!(
            patient_match(&key("123", "", "DOE"), &key("   ", "", "DOE")),
            PatientMatch::Unknown
        );
        assert_eq!(
            patient_match(&PatientKey::default(), &key("123", "", "")),
            PatientMatch::Unknown
        );
    }

    #[test]
    fn patient_id_case_is_significant() {
        // Orthanc matches PatientID without case (task 0): not here.
        assert_eq!(
            patient_match(&key("OXV-1", "", ""), &key("oxv-1", "", "")),
            PatientMatch::Different
        );
        // Padding is not part of the value (LO: leading and trailing spaces
        // are not significant; NUL padding from some writers).
        assert_eq!(
            patient_match(&key("OXV-1 ", "", ""), &key("OXV-1", "", "")),
            PatientMatch::Same
        );
        assert_eq!(
            patient_match(&key(" OXV-1\0", "", ""), &key("OXV-1", "", "")),
            PatientMatch::Same
        );
        // Inner spaces are kept.
        assert_eq!(
            patient_match(&key("OXV 1", "", ""), &key("OXV  1", "", "")),
            PatientMatch::Different
        );
    }

    #[test]
    fn same_id_other_name_is_flagged() {
        let id = |name: &str| key("OXV-1", "", name);
        // Case, trailing `^`, doubled and outer spaces are not differences.
        assert_eq!(
            patient_match(&id("Doe^Jane^^^"), &id("DOE^JANE")),
            PatientMatch::Same
        );
        assert_eq!(
            patient_match(&id(" DOE  ^JANE  MARIE "), &id("doe ^jane marie")),
            PatientMatch::Same
        );
        assert_eq!(
            patient_match(&id("DOE^JANE"), &id("DOE^JOHN")),
            PatientMatch::NameDiffers
        );
        // Components keep their place: family and given names swapped differ.
        assert_eq!(
            patient_match(&id("DOE^JANE"), &id("JANE^DOE")),
            PatientMatch::NameDiffers
        );
        // An unnamed side cannot differ.
        assert_eq!(patient_match(&id("DOE^JANE"), &id("")), PatientMatch::Same);
        assert_eq!(patient_match(&id("^^"), &id("DOE")), PatientMatch::Same);
    }

    fn ds(v: Value) -> DicomJson {
        DicomJson::from_value(v).unwrap()
    }

    #[test]
    fn patient_key_of_a_study_and_of_an_instance() {
        let study = StudySummary::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^Jane"}]},
            "00100020": {"vr": "LO", "Value": ["OXV-1"]},
            "00100021": {"vr": "LO", "Value": ["HOSP"]}
        })))
        .unwrap();
        assert_eq!(
            PatientKey::of_study(&study),
            key("OXV-1", "HOSP", "Doe^Jane")
        );
        let meta = InstanceMeta::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["3"]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^Jane"}]},
            "00100020": {"vr": "LO", "Value": ["OXV-1"]},
            "00100021": {"vr": "LO", "Value": ["HOSP"]}
        })))
        .unwrap();
        assert_eq!(
            PatientKey::of_instance(&meta),
            key("OXV-1", "HOSP", "Doe^Jane")
        );
    }

    // --- Series matching --------------------------------------------------

    const AXIAL: Vec3 = Vec3::new(0.0, 0.0, 1.0);
    const CORONAL: Vec3 = Vec3::new(0.0, 1.0, 0.0);

    fn facts(modality: &str, description: &str, thickness: f64, number: i32) -> SeriesFacts {
        SeriesFacts {
            modality: modality.into(),
            description: description.into(),
            normal: Some(AXIAL),
            thickness: Some(thickness),
            number: Some(number),
            localizer_only: false,
        }
    }

    #[test]
    fn match_series_prefers_the_same_description() {
        let current = facts("CT", "Phantom axial", 2.0, 1);
        let candidates = [
            facts("CT", "Thorax 1 mm", 2.0, 1),
            facts("CT", "phantom  AXIAL", 5.0, 7),
            facts("CT", "Phantom axial soft tissue", 2.0, 1),
        ];
        assert_eq!(match_series(&current, &candidates), Some(1));
        // Without an equal description, the most words in common.
        let candidates = [
            facts("CT", "Thorax axial", 2.0, 1),
            facts("CT", "Phantom axial soft tissue", 5.0, 9),
            facts("CT", "Abdomen", 2.0, 1),
        ];
        assert_eq!(match_series(&current, &candidates), Some(1));
    }

    #[test]
    fn match_series_needs_the_same_modality_and_orientation() {
        let current = facts("CT", "Phantom axial", 2.0, 1);
        let mut coronal = facts("CT", "Phantom axial", 2.0, 1);
        coronal.normal = Some(CORONAL);
        let mut unknown = facts("CT", "Phantom axial", 2.0, 1);
        unknown.normal = None;
        let mr = facts("MR", "Phantom axial", 2.0, 1);
        assert_eq!(
            match_series(&current, &[mr.clone(), coronal.clone(), unknown]),
            None
        );
        // The opposite sense is still parallel; so is a small tilt.
        let mut flipped = facts("CT", "Other", 3.0, 4);
        flipped.normal = Some(Vec3::new(0.0, 0.02, -1.0));
        assert_eq!(match_series(&current, &[mr, coronal, flipped]), Some(2));
        // Modality compared without case nor padding.
        assert_eq!(
            match_series(&current, &[facts(" ct ", "x", 2.0, 1)]),
            Some(0)
        );
        // Projection images (no geometry on either side) match by the rest.
        let mut cr = facts("CR", "Thorax PA", 0.0, 1);
        (cr.normal, cr.thickness) = (None, None);
        let mut prior_cr = cr.clone();
        prior_cr.number = Some(3);
        assert_eq!(match_series(&cr, &[prior_cr]), Some(0));
        // No modality: nothing to compare.
        let mut blank = facts("", "Phantom axial", 2.0, 1);
        assert_eq!(match_series(&blank, &[blank.clone()]), None);
        blank.modality = "CT".into();
        assert_eq!(
            match_series(&current, &[facts("", "Phantom axial", 2.0, 1)]),
            None
        );
    }

    #[test]
    fn match_series_skips_localizers() {
        let current = facts("CT", "Phantom axial", 2.0, 1);
        let mut scout = facts("CT", "Phantom axial", 2.0, 1);
        scout.localizer_only = true;
        let other = facts("CT", "Body", 5.0, 3);
        assert_eq!(match_series(&current, &[scout.clone(), other]), Some(1));
        assert_eq!(match_series(&current, &[scout]), None);
    }

    #[test]
    fn match_series_breaks_ties_by_thickness_then_number() {
        let current = facts("CT", "Phantom axial", 2.0, 5);
        let candidates = [
            facts("CT", "Phantom axial", 5.0, 5),
            facts("CT", "Phantom axial", 1.0, 2),
            facts("CT", "Phantom axial", 2.5, 9),
            facts("CT", "Phantom axial", 1.5, 4),
        ];
        // 2.5 (number 9) and 1.5 (number 4) are both 0.5 mm off: number 4
        // is closer to 5.
        assert_eq!(match_series(&current, &candidates), Some(3));
        let candidates = [
            facts("CT", "Phantom axial", 2.0, 9),
            facts("CT", "Phantom axial", 2.0, 3),
            facts("CT", "Phantom axial", 2.0, 7),
        ];
        // 3 and 7 are both 2 away: the first listed wins.
        assert_eq!(match_series(&current, &candidates), Some(1));
        // An unknown thickness or number ranks after any known one.
        let mut unknown = facts("CT", "Phantom axial", 2.0, 5);
        (unknown.thickness, unknown.number) = (None, None);
        let candidates = [unknown, facts("CT", "Phantom axial", 8.0, 40)];
        assert_eq!(match_series(&current, &candidates), Some(1));
    }

    #[test]
    fn no_candidate_is_none() {
        let current = facts("CT", "Phantom axial", 2.0, 1);
        assert_eq!(match_series(&current, &[]), None);
        assert_eq!(
            match_series(&current, &[facts("PT", "PET AC", 4.0, 6)]),
            None
        );
    }

    // --- Stacks of the seed's current and prior studies -------------------

    /// The seed's phantom: slice `n` (1-based) at z = 2(n − 1) + `shift`,
    /// 64 slices of 256 × 256 pixels of 1 mm, axial, `frame` as frame of
    /// reference.
    fn seed_stack(series: &str, shift: f64, iop: [f64; 6]) -> ImageStack {
        let instances = (1..=64)
            .map(|n| {
                InstanceMeta::from_json(&ds(json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": [series]},
                    "00080018": {"vr": "UI", "Value": [format!("{series}.{n}")]},
                    "00080060": {"vr": "CS", "Value": ["CT"]},
                    "00200013": {"vr": "IS", "Value": [n]},
                    "00280010": {"vr": "US", "Value": [256]},
                    "00280011": {"vr": "US", "Value": [256]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": [-127.5, -127.5, 2.0 * f64::from(n - 1) + shift]},
                    "00200037": {"vr": "DS", "Value": iop},
                    "00280030": {"vr": "DS", "Value": [1.0, 1.0]},
                    "00180050": {"vr": "DS", "Value": [2.0]}
                })))
                .unwrap()
            })
            .collect();
        ImageStack::from_series(instances)
    }

    const AXIAL_IOP: [f64; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

    /// 1-based slice number of a stack index.
    fn number(index: Option<usize>) -> Option<usize> {
        index.map(|i| i + 1)
    }

    fn place(stack: &ImageStack, n: usize) -> SlicePlace {
        SlicePlace::of(stack, n - 1).unwrap()
    }

    #[test]
    fn linked_slice_applies_the_offset() {
        let current = seed_stack("cur", 0.0, AXIAL_IOP);
        let prior = seed_stack("pri", 40.0, AXIAL_IOP);
        // Following positions alone (what a common frame of reference would
        // do) puts current 33 (z = 64, sphere A) against prior 13: water.
        let at_33 = place(&current, 33);
        assert!((at_33.centre.z - 64.0).abs() < 1e-9);
        assert_eq!(
            number(nearest_parallel_slice(&prior, at_33.normal, at_33.centre)),
            Some(13)
        );
        // Linked on 33 / 33: −40 mm along the normal.
        let link = SyncLink::new("cur", at_33, "pri", place(&prior, 33)).unwrap();
        assert!((link.offset_along(AXIAL) + 40.0).abs() < 1e-9);
        assert_eq!(
            number(linked_slice(&link, "cur", place(&current, 40), &prior)),
            Some(40)
        );
        assert_eq!(
            number(linked_slice(&link, "cur", place(&current, 1), &prior)),
            Some(1)
        );
        // Past the end of the prior: its last slice, as any synchronisation.
        let shifted = SyncLink::new("cur", place(&current, 1), "pri", place(&prior, 60)).unwrap();
        assert_eq!(
            number(linked_slice(&shifted, "cur", place(&current, 10), &prior)),
            Some(64)
        );
    }

    #[test]
    fn linked_slice_both_ways() {
        let current = seed_stack("cur", 0.0, AXIAL_IOP);
        let prior = seed_stack("pri", 40.0, AXIAL_IOP);
        let link = SyncLink::new("cur", place(&current, 33), "pri", place(&prior, 30)).unwrap();
        assert_eq!(
            number(linked_slice(&link, "cur", place(&current, 40), &prior)),
            Some(37)
        );
        assert_eq!(
            number(linked_slice(&link, "pri", place(&prior, 37), &current)),
            Some(40)
        );
        assert_eq!(
            number(linked_slice(&link, "pri", place(&prior, 1), &current)),
            Some(4)
        );
        // A series the link does not hold follows nothing.
        assert_eq!(
            linked_slice(&link, "other", place(&prior, 1), &current),
            None
        );
        assert!(link.involves("cur") && link.involves("pri") && !link.involves("x"));
        assert_eq!(link.other("cur"), Some("pri"));
        assert_eq!(link.other("pri"), Some("cur"));
        assert_eq!(link.other("x"), None);
    }

    #[test]
    fn linked_slice_refuses_non_parallel_stacks() {
        let current = seed_stack("cur", 0.0, AXIAL_IOP);
        // Coronal images: rows along x, columns going down (−z).
        let coronal = seed_stack("cor", 0.0, [1.0, 0.0, 0.0, 0.0, 0.0, -1.0]);
        let at = place(&current, 33);
        assert_eq!(SyncLink::new("cur", at, "cor", place(&coronal, 33)), None);
        let prior = seed_stack("pri", 40.0, AXIAL_IOP);
        let link = SyncLink::new("cur", at, "pri", place(&prior, 33)).unwrap();
        // A link whose other side is shown on non-parallel images follows
        // nothing.
        assert_eq!(linked_slice(&link, "cur", at, &coronal), None);
        // An empty stack neither.
        let empty = ImageStack::from_series(Vec::new());
        assert_eq!(linked_slice(&link, "cur", at, &empty), None);
        assert_eq!(SlicePlace::of(&empty, 0), None);
    }

    #[test]
    fn offset_along_normal_is_signed() {
        let current = seed_stack("cur", 0.0, AXIAL_IOP);
        let prior = seed_stack("pri", 40.0, AXIAL_IOP);
        let link = SyncLink::new("cur", place(&current, 33), "pri", place(&prior, 33)).unwrap();
        assert!((link.offset_along(AXIAL) + 40.0).abs() < 1e-9);
        assert!((link.offset_along(-AXIAL) - 40.0).abs() < 1e-9);
        // Not a unit vector: still in mm.
        assert!((link.offset_along(AXIAL.scale(3.0)) + 40.0).abs() < 1e-9);
        let back = SyncLink::new("pri", place(&prior, 33), "cur", place(&current, 33)).unwrap();
        assert!((back.offset_along(AXIAL) - 40.0).abs() < 1e-9);
        // In-plane differences of the centres do not count.
        let moved = SlicePlace {
            centre: place(&prior, 33).centre + Vec3::new(30.0, -12.0, 0.0),
            ..place(&prior, 33)
        };
        let link = SyncLink::new("cur", place(&current, 33), "pri", moved).unwrap();
        assert!((link.offset_along(AXIAL) + 40.0).abs() < 1e-9);
        assert_eq!(link.offset_along(Vec3::default()), 0.0);
    }

    #[test]
    fn sync_link_refuses_odd_places() {
        let good = SlicePlace {
            centre: Vec3::default(),
            normal: AXIAL,
        };
        let nan = SlicePlace {
            centre: Vec3::new(f64::NAN, 0.0, 0.0),
            normal: AXIAL,
        };
        let flat = SlicePlace {
            centre: Vec3::default(),
            normal: Vec3::default(),
        };
        assert_eq!(SyncLink::new("a", good, "b", nan), None);
        assert_eq!(SyncLink::new("a", flat, "b", good), None);
        // A series is not linked with itself.
        assert_eq!(SyncLink::new("a", good, "a", good), None);
        let link = SyncLink::new("a", good, "b", good).unwrap();
        let stack = seed_stack("b", 0.0, AXIAL_IOP);
        assert_eq!(linked_slice(&link, "a", nan, &stack), None);
        assert_eq!(linked_slice(&link, "a", flat, &stack), None);
    }

    #[test]
    fn series_facts_of_a_summary_and_its_stack() {
        let summary = SeriesSummary {
            study_uid: "1".into(),
            series_uid: "cur".into(),
            modality: "CT".into(),
            description: "Phantom axial".into(),
            series_number: Some(1),
            ..Default::default()
        };
        let stack = seed_stack("cur", 0.0, AXIAL_IOP);
        let f = SeriesFacts::of(&summary, Some(&stack));
        assert_eq!(
            (f.modality.as_str(), f.description.as_str(), f.number),
            ("CT", "Phantom axial", Some(1))
        );
        assert!((f.normal.unwrap() - AXIAL).norm() < 1e-9);
        assert_eq!(f.thickness, Some(2.0));
        assert!(!f.localizer_only);
        // Without its stack: no geometry.
        let bare = SeriesFacts::of(&summary, None);
        assert_eq!(
            (bare.normal, bare.thickness, bare.localizer_only),
            (None, None, false)
        );
        // A scout series.
        let scout = ImageStack::from_series(
            stack
                .instances
                .iter()
                .take(2)
                .map(|m| {
                    let mut v: Value = serde_json::from_str(&m.raw.to_json_string()).unwrap();
                    v["00080008"] =
                        json!({"vr": "CS", "Value": ["ORIGINAL", "PRIMARY", "LOCALIZER"]});
                    InstanceMeta::from_json(&ds(v)).unwrap()
                })
                .collect(),
        );
        assert!(SeriesFacts::of(&summary, Some(&scout)).localizer_only);
        // An empty stack (a video series) has no geometry and is no scout.
        let empty = ImageStack::from_series(Vec::new());
        let f = SeriesFacts::of(&summary, Some(&empty));
        assert_eq!((f.normal, f.localizer_only), (None, false));
        // The modality of the stack when the QIDO row lacks it.
        let blank = SeriesSummary {
            modality: String::new(),
            ..summary
        };
        assert_eq!(SeriesFacts::of(&blank, Some(&stack)).modality, "CT");
    }

    // --- Grouping by study ------------------------------------------------

    #[test]
    fn group_by_study_keeps_order() {
        let items = [
            ("s1", 1),
            ("s2", 2),
            ("s1", 3),
            ("", 4),
            ("s3", 5),
            ("s2", 6),
        ];
        let groups = group_by_study(&items, |(s, _)| (!s.is_empty()).then(|| s.to_string()));
        let shape: Vec<(Option<&str>, Vec<i32>)> = groups
            .iter()
            .map(|g| {
                (
                    g.study_uid.as_deref(),
                    g.items.iter().map(|i| i.1).collect(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                (Some("s1"), vec![1, 3]),
                (Some("s2"), vec![2, 6]),
                (None, vec![4]),
                (Some("s3"), vec![5]),
            ]
        );
        let none: [(&str, i32); 0] = [];
        assert!(group_by_study(&none, |_| None).is_empty());
    }

    #[test]
    fn annotation_without_study_goes_to_its_series_study() {
        let resolver = |series: &str| match series {
            "cur" | "mpr:Coronal:cur" => Some("study-cur".to_string()),
            "pri" => Some("study-pri".to_string()),
            _ => None,
        };
        let on = |series: &str, study: Option<&str>| Annotation {
            series_uid: series.into(),
            study_uid: study.map(str::to_owned),
            ..Default::default()
        };
        // Its own study first, even against the resolver.
        assert_eq!(
            annotation_study(&on("cur", Some("study-x")), resolver).as_deref(),
            Some("study-x")
        );
        assert_eq!(
            annotation_study(&on("pri", None), resolver).as_deref(),
            Some("study-pri")
        );
        // An empty study counts as none.
        assert_eq!(
            annotation_study(&on("pri", Some("")), resolver).as_deref(),
            Some("study-pri")
        );
        // An MPR plane whose store is gone: the study of its base series.
        assert_eq!(
            annotation_study(&on("mpr:Oblique 1:pri", None), resolver).as_deref(),
            Some("study-pri")
        );
        let read_back = Annotation {
            mpr_plane: Some(crate::annotation::MprPlaneRef {
                base_series_uid: "pri".into(),
                plane_name: "Coronal".into(),
                normal: CORONAL,
                right: Vec3::new(1.0, 0.0, 0.0),
                down: Vec3::new(0.0, 0.0, -1.0),
            }),
            ..on("gone", None)
        };
        assert_eq!(
            annotation_study(&read_back, resolver).as_deref(),
            Some("study-pri")
        );
        assert_eq!(annotation_study(&on("unknown", None), resolver), None);

        let annotations = [
            on("cur", None),
            on("pri", None),
            on("cur", Some("study-cur")),
        ];
        let groups = group_by_study(&annotations, |a| annotation_study(a, resolver));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].study_uid.as_deref(), Some("study-cur"));
        assert_eq!(groups[0].items.len(), 2);
        assert_eq!(groups[1].study_uid.as_deref(), Some("study-pri"));
    }

    // --- Study label ------------------------------------------------------

    fn study(uid: &str, date: &str) -> StudySummary {
        StudySummary {
            study_uid: uid.into(),
            study_date: date.into(),
            ..Default::default()
        }
    }

    #[test]
    fn study_label_current_prior_other() {
        let current = study("cur", "20261030");
        let date = |y, m, d| {
            Some(StudyDate {
                year: y,
                month: m,
                day: d,
            })
        };
        assert_eq!(
            study_label(&current, &current),
            StudyLabel {
                role: StudyRole::Current,
                date: date(2026, 10, 30)
            }
        );
        let prior = study_label(&study("pri", "20251030"), &current);
        assert_eq!(prior.role, StudyRole::Prior);
        assert_eq!(prior.date, date(2025, 10, 30));
        // Later, the same day, or undated: another study, never « prior ».
        assert_eq!(
            study_label(&study("b", "20270112"), &current).role,
            StudyRole::Other
        );
        assert_eq!(
            study_label(&study("c", "20261030"), &current).role,
            StudyRole::Other
        );
        assert_eq!(
            study_label(&study("d", ""), &current),
            StudyLabel {
                role: StudyRole::Other,
                date: None
            }
        );
        assert_eq!(
            study_label(&study("e", "20251030"), &study("cur", "")).role,
            StudyRole::Other
        );
        // In the reader's language.
        let d = prior.date.unwrap();
        assert_eq!(d.format(DateFormat::DayMonthYearSlash), "30/10/2025");
        assert_eq!(d.format(DateFormat::DayMonthYearDot), "30.10.2025");
        assert_eq!(d.format(DateFormat::Iso), "2025-10-30");
        assert_eq!(
            StudyDate::parse("20270102")
                .unwrap()
                .format(DateFormat::DayMonthYearSlash),
            "02/01/2027"
        );
    }

    #[test]
    fn study_date_parses_only_real_dates() {
        assert_eq!(
            StudyDate::parse(" 20240229 "),
            Some(StudyDate {
                year: 2024,
                month: 2,
                day: 29
            })
        );
        for bad in [
            "",
            "2025",
            "20251301",
            "20250001",
            "20250230",
            "20230229",
            "21000229",
            "2025103a",
            "2025-10-30",
            "202510300",
            "00001030",
        ] {
            assert_eq!(StudyDate::parse(bad), None, "{bad}");
        }
        assert_eq!(StudyDate::parse("20000229").map(|d| d.day), Some(29));
    }
}
