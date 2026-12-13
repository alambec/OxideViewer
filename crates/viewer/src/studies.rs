//! The studies open in the viewer's workspace (BF-06): the current study
//! (the first of the address) and the others of the same patient opened
//! beside it. Every request about a series goes to that series' own study
//! ([`OpenStudies::study_of`], `SeriesStore::study_uid`), never to « the
//! current study » by default; the only request that starts from the
//! current study is the search for the patient's other studies.
//!
//! Series UIDs are unique across studies (PS3.3 C.7.3.1), so the stores,
//! the cards and the cells stay keyed by series; a series UID listed by two
//! studies (faulty data) is kept in the first only ([`normalized`]).
//!
//! The rules are pure functions over a list of [`OpenStudy`], tested
//! natively; [`OpenStudies`] holds that list in a signal of the workspace.

use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use oxideviewer_core::comparison::{
    DateFormat, PatientKey, PatientMatch, StudyDate, StudyRole, patient_match, study_label,
};
use oxideviewer_core::overlay::format_person_name;
use oxideviewer_core::study::{SeriesSummary, StudySummary};

use crate::i18n::{Lang, lang, translate};

/// At most this many studies open together, the current one included
/// (BF-06); the address's further studies are ignored with a notice.
pub const MAX_OPEN_STUDIES: usize = 4;

/// Role of an open study in the workspace (BF-06 decision 1): it follows the
/// address, never the dates (a cell's badge words it with the dates,
/// `core::comparison::study_label`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The first study of the address.
    Current,
    /// Another study of the patient opened beside it.
    Prior,
}

/// One open study and its series.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenStudy {
    /// Its QIDO row (only `study_uid` known until the study is looked up).
    pub summary: StudySummary,
    /// Its series, sorted by series number; each one's `study_uid` is this
    /// study's (the study that listed it, where its requests go).
    pub series: Vec<SeriesSummary>,
    pub role: Role,
    /// Index of its colour among the study colour tokens: 0 for the current
    /// study, then one per other study in their order ([`ordered`]).
    pub colour: usize,
    /// Its patient as the admission compared it ([`LookedUp::patient`]): the
    /// QIDO row's, with the issuer of its first instance's WADO metadata.
    pub patient: PatientKey,
}

impl OpenStudy {
    /// Study `summary` with the series its search returned: each one put in
    /// this study, sorted by series number.
    pub fn new(summary: StudySummary, series: Vec<SeriesSummary>, role: Role) -> OpenStudy {
        let series = listed_in(&summary.study_uid, series);
        let patient = PatientKey::of_study(&summary);
        OpenStudy {
            summary,
            series,
            role,
            colour: 0,
            patient,
        }
    }

    pub fn uid(&self) -> &str {
        &self.summary.study_uid
    }
}

/// The series a search of study `study_uid` returned, as the workspace keeps
/// them: each one in that study (a row naming another study is still served
/// under the one that listed it), sorted by series number (unnumbered last).
pub fn listed_in(study_uid: &str, mut series: Vec<SeriesSummary>) -> Vec<SeriesSummary> {
    for s in &mut series {
        if s.study_uid != study_uid {
            s.study_uid = study_uid.to_owned();
        }
    }
    series.sort_by_key(|s| s.series_number.unwrap_or(i32::MAX));
    series
}

/// The study holding series `series_uid` among `studies`.
pub fn study_of(studies: &[OpenStudy], series_uid: &str) -> Option<String> {
    studies
        .iter()
        .find(|study| study.series.iter().any(|s| s.series_uid == series_uid))
        .map(|study| study.uid().to_owned())
}

/// Every series of `studies`, study after study.
pub fn all_series(studies: &[OpenStudy]) -> Vec<SeriesSummary> {
    studies
        .iter()
        .flat_map(|study| study.series.iter().cloned())
        .collect()
}

/// `studies` with each series UID kept in the first study listing it only;
/// returns the (study, series) pairs dropped, for a notice.
pub fn normalized(studies: &mut [OpenStudy]) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut dropped = Vec::new();
    for study in studies.iter_mut() {
        let uid = study.summary.study_uid.clone();
        study.series.retain(|s| {
            let first = seen.insert(s.series_uid.clone());
            if !first {
                dropped.push((uid.clone(), s.series_uid.clone()));
            }
            first
        });
    }
    dropped
}

/// The SOP classes already looked up (`waveforms::look_up_classes`) for the
/// series of `old`, copied onto the same series of `new`, so that a refresh
/// does not list their instances again.
pub fn keep_known_classes(old: &[SeriesSummary], new: &mut [SeriesSummary]) {
    let known: HashMap<&str, &Option<Vec<String>>> = old
        .iter()
        .map(|s| (s.series_uid.as_str(), &s.sop_classes))
        .collect();
    for s in new {
        if let Some(classes) = known.get(s.series_uid.as_str()) {
            s.sop_classes.clone_from(classes);
        }
    }
}

/// `studies` after a new search of study `study_uid` returned `series`
/// (after a STOW to it): that study's series replaced, the others kept, a
/// series UID still kept in the first study listing it. A study no longer
/// open is left alone. Returns the pairs dropped as duplicates.
pub fn merge_series(
    studies: &mut [OpenStudy],
    study_uid: &str,
    series: Vec<SeriesSummary>,
) -> Vec<(String, String)> {
    let Some(study) = studies.iter_mut().find(|s| s.uid() == study_uid) else {
        return Vec::new();
    };
    study.series = listed_in(study_uid, series);
    normalized(studies)
}

/// How `lang` writes a study date: `30/10/2025` in French and Italian,
/// `30.10.2025` in German, `2025-10-30` in English.
pub fn date_format(lang: Lang) -> DateFormat {
    match lang {
        Lang::Fr | Lang::It => DateFormat::DayMonthYearSlash,
        Lang::De => DateFormat::DayMonthYearDot,
        Lang::En => DateFormat::Iso,
    }
}

/// What a message calls `study` in a workspace whose current study is
/// `current`, in `lang`, lower case: « courant », « antérieur du
/// 30/10/2025 », « autre examen du 12/01/2027 » (a later or same-day study:
/// never « antérieur » without proof, `core::comparison::study_label`),
/// « autre examen » (undated).
pub fn study_name_in(study: &StudySummary, current: &StudySummary, lang: Lang) -> String {
    let label = study_label(study, current);
    let date = label.date.map(|d| d.format(date_format(lang)));
    match (label.role, date) {
        (StudyRole::Current, _) => translate(lang, "courant").to_owned(),
        (StudyRole::Prior, Some(date)) => {
            translate(lang, "antérieur du {date}").replace("{date}", &date)
        }
        (_, Some(date)) => translate(lang, "autre examen du {date}").replace("{date}", &date),
        (_, None) => translate(lang, "autre examen").to_owned(),
    }
}

/// `text` with a capital first letter (a heading, a CSV cell).
pub fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A study as the panels group by it: its rank among the open studies (the
/// current first), its UID and its name ([`study_name_in`], capitalised).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StudyTag {
    pub rank: usize,
    pub uid: String,
    pub name: String,
}

/// The tag of study `uid` among `studies`, in `lang`; `None` for a study
/// not open.
pub fn study_tag(studies: &[OpenStudy], uid: &str, lang: Lang) -> Option<StudyTag> {
    let current = studies
        .iter()
        .find(|s| s.role == Role::Current)
        .or_else(|| studies.first())?;
    let (rank, study) = studies.iter().enumerate().find(|(_, s)| s.uid() == uid)?;
    Some(StudyTag {
        rank,
        uid: uid.to_owned(),
        name: capitalized(&study_name_in(&study.summary, &current.summary, lang)),
    })
}

/// `items` in sections, one per study, the open studies' order (the current
/// first, items of no open study last), each in the items' order: what the
/// measurements and key image lists show when several studies are open.
pub fn sections<T>(
    items: Vec<T>,
    tag: impl Fn(&T) -> Option<StudyTag>,
) -> Vec<(Option<StudyTag>, Vec<T>)> {
    let mut sections: Vec<(Option<StudyTag>, Vec<T>)> = Vec::new();
    for item in items {
        let t = tag(&item);
        match sections.iter_mut().find(|(s, _)| *s == t) {
            Some((_, list)) => list.push(item),
            None => sections.push((t, vec![item])),
        }
    }
    sections.sort_by_key(|(t, _)| t.as_ref().map_or(usize::MAX, |t| t.rank));
    sections
}

// --- Opening the studies of the address (BF-06 task 5) ---------------------

/// The studies the address asks for, each once in its first place: the
/// first [`MAX_OPEN_STUDIES`] opened, the others returned apart (ignored
/// with a notice).
pub fn requested(uids: Vec<String>) -> (Vec<String>, Vec<String>) {
    let mut seen = HashSet::new();
    let unique: Vec<String> = uids
        .into_iter()
        .filter(|u| seen.insert(u.clone()))
        .collect();
    let cut = unique.len().min(MAX_OPEN_STUDIES);
    let (kept, ignored) = unique.split_at(cut);
    (kept.to_vec(), ignored.to_vec())
}

/// What the lookup of one study of the address found.
#[derive(Debug, Clone, PartialEq)]
pub struct LookedUp {
    pub uid: String,
    /// Its QIDO row (`/studies?StudyInstanceUID=`), the one naming it; `None`
    /// when not looked up (a study alone) or not found.
    pub row: Option<StudySummary>,
    /// The study and patient attributes of its first instance's WADO
    /// metadata, which give the issuer a QIDO row may withhold (the IDC
    /// proxy); `None` when not looked up or unreadable.
    pub header: Option<StudySummary>,
    /// Its series (each in this study), or why they could not be listed.
    pub series: Result<Vec<SeriesSummary>, String>,
}

/// `a`, its empty fields filled from `b`.
fn filled(mut a: StudySummary, b: &StudySummary) -> StudySummary {
    let fill = |x: &mut String, y: &String| {
        if x.trim().is_empty() {
            x.clone_from(y);
        }
    };
    fill(&mut a.patient_name, &b.patient_name);
    fill(&mut a.patient_id, &b.patient_id);
    fill(&mut a.issuer_of_patient_id, &b.issuer_of_patient_id);
    fill(&mut a.patient_birth_date, &b.patient_birth_date);
    fill(&mut a.patient_sex, &b.patient_sex);
    fill(&mut a.study_date, &b.study_date);
    fill(&mut a.study_time, &b.study_time);
    fill(&mut a.accession_number, &b.accession_number);
    fill(&mut a.description, &b.description);
    a
}

impl LookedUp {
    /// The study as the workspace keeps it: its QIDO row, the fields it
    /// leaves empty (the issuer…) taken from its first instance, else that
    /// instance's attributes; always under its own UID.
    pub fn summary(&self) -> StudySummary {
        let summary = match (&self.row, &self.header) {
            (Some(row), Some(header)) => filled(row.clone(), header),
            (Some(row), None) => row.clone(),
            (None, Some(header)) => header.clone(),
            (None, None) => StudySummary::default(),
        };
        StudySummary {
            study_uid: self.uid.clone(),
            ..summary
        }
    }

    /// Its patient ([`summary`](Self::summary)'s).
    pub fn patient(&self) -> PatientKey {
        PatientKey::of_study(&self.summary())
    }

    /// The patients its QIDO row and its first instance name (those with a
    /// Patient ID): both are compared, a server need not agree with itself.
    pub fn patients(&self) -> Vec<PatientKey> {
        [&self.row, &self.header]
            .into_iter()
            .flatten()
            .map(PatientKey::of_study)
            .filter(|k| {
                !k.id
                    .trim_matches(|c: char| c.is_whitespace() || c == '\0')
                    .is_empty()
            })
            .collect()
    }
}

/// The first patient of `instances` (a stack's images, localizers and
/// videos) that is not the current study's `current` (another Patient ID or
/// issuer, or none): a study opened beside the current one is closed as
/// soon as one of its stacks shows one (BF-06, the re-check after the
/// admission on its first instance). `None` when every instance is of that
/// patient (a name written otherwise is the admission's warning).
pub fn foreign_patient<'a>(
    current: &PatientKey,
    instances: impl IntoIterator<Item = &'a oxideviewer_core::study::InstanceMeta>,
) -> Option<PatientKey> {
    instances
        .into_iter()
        .map(PatientKey::of_instance)
        .find(|key| {
            matches!(
                patient_match(current, key),
                PatientMatch::Different | PatientMatch::Unknown
            )
        })
}

/// Why a study of the address is not opened beside the current one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Another Patient ID or issuer (`PatientMatch::Different`).
    OtherPatient,
    /// A Patient ID is missing on either side: no comparison possible.
    NoPatientId,
    /// The issuer could not be read from the first instance of either
    /// study (its WADO metadata did not come): not opened unchecked.
    Unverified,
}

/// What becomes of a study of the address beside the current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Opened; `name_differs`: same Patient ID and issuer, another name
    /// (opened with a permanent warning).
    Open {
        name_differs: bool,
    },
    Refused(Refusal),
    /// Not found (no series), or its series could not be listed (the error).
    Missing(Option<String>),
}

/// Whether study `other` of the address opens beside `current` (BF-06,
/// patient safety first): every patient its row and first instance name
/// against every one of the current's, the worst result wins; a study
/// whose first instance could not be read is not opened.
pub fn verdict(current: &LookedUp, other: &LookedUp) -> Verdict {
    match &other.series {
        Err(e) => return Verdict::Missing(Some(e.clone())),
        Ok(list) if list.is_empty() => return Verdict::Missing(None),
        Ok(_) => {}
    }
    let (ours, theirs) = (current.patients(), other.patients());
    if ours.is_empty() || theirs.is_empty() {
        return Verdict::Refused(Refusal::NoPatientId);
    }
    let results: Vec<PatientMatch> = ours
        .iter()
        .flat_map(|a| theirs.iter().map(move |b| patient_match(a, b)))
        .collect();
    if results.contains(&PatientMatch::Different) {
        return Verdict::Refused(Refusal::OtherPatient);
    }
    if results.contains(&PatientMatch::Unknown) {
        return Verdict::Refused(Refusal::NoPatientId);
    }
    if current.header.is_none() || other.header.is_none() {
        return Verdict::Refused(Refusal::Unverified);
    }
    Verdict::Open {
        name_differs: results.contains(&PatientMatch::NameDiffers),
    }
}

/// What the viewer tells about the studies of the address, above its
/// cells: the banners `studies-ignored`, `study-missing`, `study-refused`
/// and the permanent `patient-name-mismatch`.
#[derive(Debug, Clone, PartialEq)]
pub enum StudyNotice {
    /// Studies beyond [`MAX_OPEN_STUDIES`].
    Ignored {
        uids: Vec<String>,
    },
    Missing {
        uid: String,
        error: Option<String>,
    },
    /// Not opened (`closed: false`), or closed once a series of it showed
    /// another patient (`closed: true`, BF-06: the re-check on its stacks).
    Refused {
        study: StudySummary,
        why: Refusal,
        current: PatientKey,
        other: PatientKey,
        closed: bool,
    },
    /// Opened: same Patient ID and issuer, another name.
    NameDiffers {
        study: StudySummary,
        current: PatientKey,
        other: PatientKey,
    },
}

impl StudyNotice {
    /// Its `data-testid`.
    pub fn testid(&self) -> &'static str {
        match self {
            StudyNotice::Ignored { .. } => "studies-ignored",
            StudyNotice::Missing { .. } => "study-missing",
            StudyNotice::Refused { .. } => "study-refused",
            StudyNotice::NameDiffers { .. } => "patient-name-mismatch",
        }
    }

    /// The study it is about (none for the ignored ones).
    pub fn study_uid(&self) -> Option<&str> {
        match self {
            StudyNotice::Ignored { .. } => None,
            StudyNotice::Missing { uid, .. } => Some(uid),
            StudyNotice::Refused { study, .. } | StudyNotice::NameDiffers { study, .. } => {
                Some(&study.study_uid)
            }
        }
    }

    /// Whether the reader may dismiss it: all but the name warning, which
    /// stays while the study is open.
    pub fn dismissible(&self) -> bool {
        !matches!(self, StudyNotice::NameDiffers { .. })
    }
}

/// The studies the address opens and what is told about the others:
/// `current` first, then the admitted others most recent first (undated
/// last), each with its colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Admission {
    pub studies: Vec<OpenStudy>,
    pub notices: Vec<StudyNotice>,
}

/// Study `other`, looked up, beside `current` ([`verdict`]): opened as a
/// prior, with the name warning when the names differ; else what is told
/// instead. Shared by the address and the priors panel.
pub fn admit_one(
    current: &LookedUp,
    other: LookedUp,
) -> Result<(OpenStudy, Option<StudyNotice>), Box<StudyNotice>> {
    let ours = current.patient();
    match verdict(current, &other) {
        Verdict::Missing(error) => Err(Box::new(StudyNotice::Missing {
            uid: other.uid.clone(),
            error,
        })),
        Verdict::Refused(why) => Err(Box::new(StudyNotice::Refused {
            study: other.summary(),
            why,
            current: ours,
            other: other.patient(),
            closed: false,
        })),
        Verdict::Open { name_differs } => {
            let summary = other.summary();
            let patient = other.patient();
            let notice = name_differs.then(|| StudyNotice::NameDiffers {
                study: summary.clone(),
                current: ours,
                other: patient.clone(),
            });
            let series = other.series.unwrap_or_default();
            let mut study = OpenStudy::new(summary, series, Role::Prior);
            study.patient = patient;
            Ok((study, notice))
        }
    }
}

/// Opens `current` and those of `others` of its patient ([`verdict`]),
/// saying why the others are not, and that `ignored` are.
pub fn admit(current: LookedUp, others: Vec<LookedUp>, ignored: Vec<String>) -> Admission {
    let mut notices = Vec::new();
    if !ignored.is_empty() {
        notices.push(StudyNotice::Ignored { uids: ignored });
    }
    let mut studies = Vec::new();
    for other in others {
        match admit_one(&current, other) {
            Ok((study, notice)) => {
                notices.extend(notice);
                studies.push(study);
            }
            Err(notice) => notices.push(*notice),
        }
    }
    let ours = current.patient();
    let summary = current.summary();
    let series = current.series.unwrap_or_default();
    let mut first = OpenStudy::new(summary, series, Role::Current);
    first.patient = ours;
    studies.insert(0, first);
    ordered(&mut studies);
    Admission { studies, notices }
}

/// `studies` in the workspace's order: the current first, then the others
/// most recent first (undated last, in their order), each coloured by its
/// place (`--study-0` for the current, then one per other).
pub fn ordered(studies: &mut [OpenStudy]) {
    studies.sort_by(|a, b| {
        let current = |s: &OpenStudy| s.role != Role::Current;
        let date = |s: &OpenStudy| std::cmp::Reverse(StudyDate::parse(&s.summary.study_date));
        let undated = |s: &OpenStudy| StudyDate::parse(&s.summary.study_date).is_none();
        (current(a), undated(a), date(a)).cmp(&(current(b), undated(b), date(b)))
    });
    for (i, study) in studies.iter_mut().enumerate() {
        study.colour = i;
    }
}

/// How a notice names a study that is not open: « du 30/10/2025 », else its
/// UID.
pub fn study_ref(study: &StudySummary, lang: Lang) -> String {
    match StudyDate::parse(&study.study_date) {
        Some(d) => translate(lang, "du {date}").replace("{date}", &d.format(date_format(lang))),
        None => study.study_uid.clone(),
    }
}

/// A patient as a notice names it: « DOE, JANE (OXV-1) », the issuer after
/// the ID (« OXV-1 / HOSP »).
pub fn patient_text(key: &PatientKey, lang: Lang) -> String {
    let name = format_person_name(&key.name);
    let (id, issuer) = (key.id.trim(), key.issuer.trim());
    let id = match (id.is_empty(), issuer.is_empty()) {
        (true, _) => translate(lang, "sans identifiant").to_owned(),
        (false, true) => id.to_owned(),
        (false, false) => format!("{id} / {issuer}"),
    };
    if name.trim().is_empty() {
        id
    } else {
        format!("{name} ({id})")
    }
}

/// What `notice` says, in `lang`, in a workspace whose current study is
/// `current`.
pub fn notice_text(notice: &StudyNotice, current: &StudySummary, lang: Lang) -> String {
    let t = |text| translate(lang, text).to_owned();
    match notice {
        StudyNotice::Ignored { uids } => t(
            "Au plus {max} examens s'ouvrent ensemble : {n} examen(s) de l'adresse ignoré(s).",
        )
        .replace("{max}", &MAX_OPEN_STUDIES.to_string())
        .replace("{n}", &uids.len().to_string()),
        StudyNotice::Missing { uid, error: None } => {
            t("Examen introuvable : {uid}.").replace("{uid}", uid)
        }
        StudyNotice::Missing {
            uid,
            error: Some(e),
        } => t("Examen indisponible : {uid} ({e}).")
            .replace("{uid}", uid)
            .replace("{e}", e),
        StudyNotice::Refused {
            study,
            why,
            current: ours,
            other,
            closed,
        } => {
            let template = match (why, closed) {
                (Refusal::OtherPatient, false) => {
                    "Examen {study} non ouvert : il est d'un autre patient, {other}, que l'examen courant, {current}."
                }
                (Refusal::OtherPatient, true) | (_, true) => {
                    "Examen {study} fermé : ses images sont d'un autre patient, {other}, que l'examen courant, {current}. Ce qui y avait été dessiné est abandonné, ni enregistré ni gardé en brouillon."
                }
                (Refusal::NoPatientId, false) => {
                    "Examen {study} non ouvert : sans identifiant patient ({other} ; examen courant : {current}), il ne peut être comparé."
                }
                (Refusal::Unverified, false) => {
                    "Examen {study} non ouvert : l'identité du patient n'a pas pu être vérifiée sur ses images ({other} ; examen courant : {current})."
                }
            };
            t(template)
                .replace("{study}", &study_ref(study, lang))
                .replace("{other}", &patient_text(other, lang))
                .replace("{current}", &patient_text(ours, lang))
        }
        StudyNotice::NameDiffers {
            study,
            current: ours,
            other,
        } => t(
            "Même identifiant patient, noms différents : {current} (examen courant) et {other} ({study}). Vérifiez qu'il s'agit du même patient.",
        )
        .replace("{current}", &format_person_name(&ours.name))
        .replace("{other}", &format_person_name(&other.name))
        .replace("{study}", &study_name_in(study, current, lang)),
    }
}

/// What a cell's badge says of its study (`cell-study`): « Courant »,
/// « Antérieur · 30/10/2025 », « Autre examen · 12/01/2027 » (a later or
/// same-day study, never « antérieur » without proof), « Autre examen ».
pub fn badge_text(study: &StudySummary, current: &StudySummary, lang: Lang) -> String {
    let label = study_label(study, current);
    let date = label.date.map(|d| d.format(date_format(lang)));
    match (label.role, date) {
        (StudyRole::Current, _) => translate(lang, "Courant").to_owned(),
        (StudyRole::Prior, Some(date)) => {
            translate(lang, "Antérieur · {date}").replace("{date}", &date)
        }
        (_, Some(date)) => translate(lang, "Autre examen · {date}").replace("{date}", &date),
        (_, None) => translate(lang, "Autre examen").to_owned(),
    }
}

/// The word of a study's role for the `data-role` attributes: `current`,
/// `prior` (dated before the current) or `other`.
pub fn role_word(study: &StudySummary, current: &StudySummary) -> &'static str {
    match study_label(study, current).role {
        StudyRole::Current => "current",
        StudyRole::Prior => "prior",
        StudyRole::Other => "other",
    }
}

/// How a cell or a section of the series panel shows its study.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudyBadge {
    pub uid: String,
    /// [`role_word`].
    pub role: &'static str,
    /// Its colour token index (`--study-<n>`).
    pub colour: usize,
    /// [`badge_text`].
    pub text: String,
}

/// The badge of study `uid` among `studies`, in `lang`.
pub fn study_badge(studies: &[OpenStudy], uid: &str, lang: Lang) -> Option<StudyBadge> {
    let current = studies
        .iter()
        .find(|s| s.role == Role::Current)
        .or_else(|| studies.first())?;
    let study = studies.iter().find(|s| s.uid() == uid)?;
    Some(StudyBadge {
        uid: uid.to_owned(),
        role: role_word(&study.summary, &current.summary),
        colour: study.colour,
        text: badge_text(&study.summary, &current.summary, lang),
    })
}

// --- The patient's other studies (BF-06 task 6) ----------------------------

/// At most this many studies listed by the priors panel; the search asks
/// one more, to know when the list is cut (`priors-truncated`).
pub const MAX_LISTED_STUDIES: usize = 200;

/// What the priors panel lists.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PriorList {
    /// The current study and the patient's others, most recent first.
    pub rows: Vec<StudySummary>,
    /// The server returned more than [`MAX_LISTED_STUDIES`]: the list is cut
    /// (and, servers listing studies in any order, may miss some).
    pub truncated: bool,
}

/// Whether a row of the search by Patient ID is of the current study's
/// patient (`patients`: those of its QIDO row and first instance): the same
/// Patient ID and issuer as each of them, a name aside (opened with the
/// name warning). A row without Patient ID, or of another, is never listed.
fn same_patient(patients: &[PatientKey], row: &StudySummary) -> bool {
    let key = PatientKey::of_study(row);
    !patients.is_empty()
        && patients.iter().all(|p| {
            matches!(
                patient_match(p, &key),
                PatientMatch::Same | PatientMatch::NameDiffers
            )
        })
}

/// The rows a search by the current study's Patient ID returned, as the
/// priors panel lists them: only those of its patient ([`same_patient`]:
/// a server ignoring the filter, or matching it without case, never lets
/// another patient in), each study once, the current one always (`current`
/// when the server left it out), most recent first (undated last, then in
/// the server's order), at most [`MAX_LISTED_STUDIES`].
pub fn prior_list(
    current: &StudySummary,
    patients: &[PatientKey],
    rows: Vec<StudySummary>,
) -> PriorList {
    let truncated = rows.len() > MAX_LISTED_STUDIES;
    let mut seen = HashSet::new();
    let mut listed: Vec<StudySummary> = rows
        .into_iter()
        .filter(|row| row.study_uid != current.study_uid && same_patient(patients, row))
        .filter(|row| seen.insert(row.study_uid.clone()))
        .collect();
    listed.push(current.clone());
    // Stable: the server's order among equal dates.
    listed.sort_by_key(|row| {
        let date = StudyDate::parse(&row.study_date);
        (date.is_none(), std::cmp::Reverse(date))
    });
    if listed.len() > MAX_LISTED_STUDIES {
        listed.truncate(MAX_LISTED_STUDIES);
        // The current study stays listed, in the last place if it was cut.
        if !listed.iter().any(|r| r.study_uid == current.study_uid) {
            listed[MAX_LISTED_STUDIES - 1] = current.clone();
        }
    }
    PriorList {
        rows: listed,
        truncated,
    }
}

/// `search` (the address's query, with or without its `?`) with
/// `StudyInstanceUIDs` set to `uids` (the open studies, the current first;
/// literal commas), every other parameter kept as it was, in its place: what
/// `history.replaceState` writes after a study opens or closes, so that a
/// reload opens the same studies.
pub fn search_with_studies(search: &str, uids: &[String]) -> String {
    let value = format!("StudyInstanceUIDs={}", uids.join(","));
    let mut replaced = false;
    let mut pairs: Vec<String> = search
        .trim_start_matches('?')
        .split('&')
        .filter(|p| !p.is_empty())
        .filter_map(|p| {
            if p.split('=').next() == Some("StudyInstanceUIDs") {
                // The first occurrence only, replaced.
                (!std::mem::replace(&mut replaced, true)).then(|| value.clone())
            } else {
                Some(p.to_owned())
            }
        })
        .collect();
    if !replaced {
        pairs.insert(0, value);
    }
    format!("?{}", pairs.join("&"))
}

/// The studies of the workspace, in a signal created under its owner and
/// provided as a context (`expect_context::<OpenStudies>()`).
#[derive(Debug, Clone, Copy)]
pub struct OpenStudies(RwSignal<Vec<OpenStudy>>);

impl OpenStudies {
    /// The workspace's studies, the current one first; a series UID listed by
    /// two of them kept in the first.
    pub fn new(mut studies: Vec<OpenStudy>) -> OpenStudies {
        let dropped = normalized(&mut studies);
        for (study, series) in dropped {
            leptos::logging::warn!("series {series} also listed by study {study}: ignored there");
        }
        OpenStudies(RwSignal::new(studies))
    }

    /// The study of series `series_uid`, `None` for a series of no open
    /// study (or once the workspace is gone). Not tracked: the study of a
    /// listed series never changes, and a request reads it when it starts.
    pub fn study_of(&self, series_uid: &str) -> Option<String> {
        self.0
            .try_with_untracked(|list| study_of(list, series_uid))
            .flatten()
    }

    /// Every series of the open studies, study after study (tracked).
    pub fn all_series(&self) -> Vec<SeriesSummary> {
        self.0.with(|list| all_series(list))
    }

    /// The series of study `study_uid` (not tracked), empty for a study not
    /// open.
    pub fn series_of_untracked(&self, study_uid: &str) -> Vec<SeriesSummary> {
        self.0
            .try_with_untracked(|list| {
                list.iter()
                    .find(|s| s.uid() == study_uid)
                    .map(|s| s.series.clone())
            })
            .flatten()
            .unwrap_or_default()
    }

    /// The series UIDs of the study holding series `series_uid` (not
    /// tracked), itself included; empty for a series of no open study. What
    /// a PET or a dose fuses onto first (BF-06 decision 4).
    pub fn sibling_series(&self, series_uid: &str) -> Vec<String> {
        self.study_of(series_uid)
            .map(|study| {
                self.series_of_untracked(&study)
                    .into_iter()
                    .map(|s| s.series_uid)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The QIDO row of open study `uid` (not tracked).
    pub fn summary_of(&self, uid: &str) -> Option<StudySummary> {
        self.0
            .try_with_untracked(|list| {
                list.iter()
                    .find(|s| s.uid() == uid)
                    .map(|s| s.summary.clone())
            })
            .flatten()
    }

    /// The current study (not tracked: it never changes).
    pub fn current(&self) -> Option<OpenStudy> {
        self.0
            .try_with_untracked(|list| {
                list.iter()
                    .find(|s| s.role == Role::Current)
                    .or_else(|| list.first())
                    .cloned()
            })
            .flatten()
    }

    /// The UID of the current study (not tracked).
    pub fn current_uid(&self) -> Option<String> {
        self.current().map(|s| s.summary.study_uid)
    }

    /// The UIDs of the open studies, the current one first (not tracked).
    pub fn uids_untracked(&self) -> Vec<String> {
        self.0
            .try_with_untracked(|list| list.iter().map(|s| s.uid().to_owned()).collect())
            .unwrap_or_default()
    }

    /// Whether several studies are open (tracked): the lists then group by
    /// study, and the messages name each one.
    pub fn several(&self) -> bool {
        self.0.with(|list| list.len() > 1)
    }

    /// What a message calls study `uid` ([`study_name_in`], the current
    /// language; tracked by the language only); its UID for a study not open.
    pub fn name_of(&self, uid: &str) -> String {
        let lang = lang();
        self.0
            .try_with_untracked(|list| {
                let current = list
                    .iter()
                    .find(|s| s.role == Role::Current)
                    .or_else(|| list.first())?;
                let study = list.iter().find(|s| s.uid() == uid)?;
                Some(study_name_in(&study.summary, &current.summary, lang))
            })
            .flatten()
            .unwrap_or_else(|| uid.to_owned())
    }

    /// The tag of study `uid` ([`study_tag`]; tracked).
    pub fn tag_of(&self, uid: &str) -> Option<StudyTag> {
        let lang = lang();
        self.0.with(|list| study_tag(list, uid, lang))
    }

    /// The open studies (tracked).
    pub fn get(&self) -> Vec<OpenStudy> {
        self.0.get()
    }

    /// The badge of the study holding series `series_uid` (tracked: the
    /// studies, the language), `None` while one study only is open (a cell
    /// then looks as before) or for a series of no open study.
    pub fn badge_of_series(&self, series_uid: &str) -> Option<StudyBadge> {
        let lang = lang();
        self.0
            .try_with(|list| {
                if list.len() < 2 {
                    return None;
                }
                let uid = study_of(list, series_uid)?;
                study_badge(list, &uid, lang)
            })
            .flatten()
    }

    /// The badge of open study `uid` (tracked).
    pub fn badge_of(&self, uid: &str) -> Option<StudyBadge> {
        let lang = lang();
        self.0
            .try_with(|list| study_badge(list, uid, lang))
            .flatten()
    }

    /// Whether several studies are open (not tracked).
    pub fn several_untracked(&self) -> bool {
        self.0
            .try_with_untracked(|list| list.len() > 1)
            .unwrap_or(false)
    }

    /// The number of open studies (tracked).
    pub fn len(&self) -> usize {
        self.0.with(Vec::len)
    }

    /// Whether no study is open (tracked; never inside a workspace).
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether study `uid` is open (tracked).
    pub fn is_open(&self, uid: &str) -> bool {
        self.0.with(|list| list.iter().any(|s| s.uid() == uid))
    }

    /// The same, untracked; false once the workspace is gone (after an
    /// await: a STOW checks its study is still open).
    pub fn is_open_untracked(&self, uid: &str) -> bool {
        self.0
            .try_with_untracked(|list| list.iter().any(|s| s.uid() == uid))
            .unwrap_or(false)
    }

    /// The UIDs of the open studies, the current one first (tracked).
    pub fn uids(&self) -> Vec<String> {
        self.0
            .with(|list| list.iter().map(|s| s.uid().to_owned()).collect())
    }

    /// Opens `study` beside the others (admitted by [`verdict`]), unless it
    /// is open already or [`MAX_OPEN_STUDIES`] are; the studies ordered and
    /// recoloured again ([`ordered`]), a series it shares with an open study
    /// kept in the first. Whether it was opened. `try_`: after an await.
    pub fn open(&self, study: OpenStudy) -> bool {
        let mut opened = false;
        let mut dropped = Vec::new();
        self.0.try_update(|list| {
            if list.len() >= MAX_OPEN_STUDIES || list.iter().any(|s| s.uid() == study.uid()) {
                return;
            }
            list.push(study);
            dropped = normalized(list);
            ordered(list);
            opened = true;
        });
        for (study, series) in dropped {
            leptos::logging::warn!("series {series} also listed by study {study}: ignored there");
        }
        opened
    }

    /// The current study's row and patient, once looked up (a study opened
    /// alone holds only its UID until the priors panel looks it up): what
    /// its badges and the others' compare with.
    pub fn identify_current(&self, summary: StudySummary, patient: PatientKey) {
        self.0.try_update(|list| {
            if let Some(current) = list.iter_mut().find(|s| s.role == Role::Current)
                && current.uid() == summary.study_uid
            {
                current.summary = summary;
                current.patient = patient;
            }
        });
    }

    /// Closes study `uid` (never the current one): its series leave the
    /// workspace. Returns it, `None` when it was not open.
    pub fn close(&self, uid: &str) -> Option<OpenStudy> {
        let mut closed = None;
        self.0.try_update(|list| {
            if let Some(i) = list
                .iter()
                .position(|s| s.uid() == uid && s.role != Role::Current)
            {
                closed = Some(list.remove(i));
                ordered(list);
            }
        });
        closed
    }

    /// Replaces the series of study `study_uid` by a new search's (after a
    /// STOW to it): [`merge_series`]. `try_`: called after an await.
    pub fn merge_series(&self, study_uid: &str, series: Vec<SeriesSummary>) {
        let mut dropped = Vec::new();
        self.0.try_update(|list| {
            dropped = merge_series(list, study_uid, series);
        });
        for (study, series) in dropped {
            leptos::logging::warn!("series {series} also listed by study {study}: ignored there");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(study: &str, uid: &str, number: i32) -> SeriesSummary {
        SeriesSummary {
            study_uid: study.into(),
            series_uid: uid.into(),
            modality: "CT".into(),
            series_number: Some(number),
            ..SeriesSummary::default()
        }
    }

    fn study(uid: &str, role: Role, list: Vec<SeriesSummary>) -> OpenStudy {
        OpenStudy::new(
            StudySummary {
                study_uid: uid.into(),
                ..StudySummary::default()
            },
            list,
            role,
        )
    }

    fn uids(list: &[SeriesSummary]) -> Vec<&str> {
        list.iter().map(|s| s.series_uid.as_str()).collect()
    }

    #[test]
    fn study_of_finds_the_series_study() {
        let studies = vec![
            study("1.1", Role::Current, vec![series("1.1", "a", 1)]),
            study(
                "2.2",
                Role::Prior,
                vec![series("2.2", "b", 1), series("2.2", "c", 2)],
            ),
        ];
        assert_eq!(study_of(&studies, "a").as_deref(), Some("1.1"));
        assert_eq!(study_of(&studies, "c").as_deref(), Some("2.2"));
        // Never the current study by default.
        assert_eq!(study_of(&studies, "unknown"), None);
        assert_eq!(uids(&all_series(&studies)), ["a", "b", "c"]);
    }

    #[test]
    fn series_are_put_in_the_study_that_listed_them_and_sorted() {
        let s = study(
            "1.1",
            Role::Current,
            vec![
                SeriesSummary {
                    series_number: None,
                    ..series("1.1", "late", 0)
                },
                series("9.9", "b", 2),
                series("1.1", "a", 1),
            ],
        );
        assert_eq!(uids(&s.series), ["a", "b", "late"]);
        assert!(s.series.iter().all(|x| x.study_uid == "1.1"));
    }

    #[test]
    fn refresh_merges_one_study() {
        let mut studies = vec![
            study("1.1", Role::Current, vec![series("1.1", "a", 1)]),
            study("2.2", Role::Prior, vec![series("2.2", "b", 1)]),
        ];
        let prior_before = studies[1].clone();
        let dropped = merge_series(
            &mut studies,
            "1.1",
            vec![series("1.1", "seg", 300), series("1.1", "a", 1)],
        );
        assert!(dropped.is_empty());
        assert_eq!(uids(&studies[0].series), ["a", "seg"]);
        assert_eq!(studies[1], prior_before);
        // A study closed meanwhile is left alone.
        assert!(merge_series(&mut studies, "3.3", vec![series("3.3", "x", 1)]).is_empty());
        assert_eq!(uids(&all_series(&studies)), ["a", "seg", "b"]);
    }

    #[test]
    fn known_classes_are_kept_by_a_refresh() {
        let mut old = series("1.1", "ecg", 1);
        old.sop_classes = Some(vec!["1.2.840.10008.5.1.4.1.1.9.1.1".into()]);
        let mut new = vec![series("1.1", "ecg", 1), series("1.1", "other", 2)];
        keep_known_classes(&[old.clone()], &mut new);
        assert_eq!(new[0].sop_classes, old.sop_classes);
        assert_eq!(new[1].sop_classes, None);
    }

    #[test]
    fn duplicate_series_uid_kept_in_the_first_study() {
        let mut studies = vec![
            study("1.1", Role::Current, vec![series("1.1", "a", 1)]),
            study(
                "2.2",
                Role::Prior,
                vec![series("2.2", "a", 1), series("2.2", "b", 2)],
            ),
        ];
        assert_eq!(
            normalized(&mut studies),
            vec![("2.2".to_owned(), "a".to_owned())]
        );
        assert_eq!(uids(&studies[0].series), ["a"]);
        assert_eq!(uids(&studies[1].series), ["b"]);
        assert_eq!(study_of(&studies, "a").as_deref(), Some("1.1"));
        // A refresh of the prior listing it again does not move it.
        let dropped = merge_series(
            &mut studies,
            "2.2",
            vec![series("2.2", "a", 1), series("2.2", "b", 2)],
        );
        assert_eq!(dropped, vec![("2.2".to_owned(), "a".to_owned())]);
        assert_eq!(study_of(&studies, "a").as_deref(), Some("1.1"));
        // A refresh of the current study listing a prior's series takes it.
        let dropped = merge_series(
            &mut studies,
            "1.1",
            vec![series("1.1", "a", 1), series("1.1", "b", 2)],
        );
        assert_eq!(dropped, vec![("2.2".to_owned(), "b".to_owned())]);
        assert!(studies[1].series.is_empty());
    }

    fn dated(uid: &str, date: &str, role: Role) -> OpenStudy {
        OpenStudy::new(
            StudySummary {
                study_uid: uid.into(),
                study_date: date.into(),
                ..StudySummary::default()
            },
            Vec::new(),
            role,
        )
    }

    #[test]
    fn studies_are_named_by_role_and_date_in_each_language() {
        let current = dated("1.1", "20261030", Role::Current);
        let prior = dated("2.2", "20251030", Role::Prior);
        let later = dated("3.3", "20270112", Role::Prior);
        let undated = dated("4.4", "", Role::Prior);
        let name = |s: &OpenStudy, lang| study_name_in(&s.summary, &current.summary, lang);
        assert_eq!(name(&current, Lang::Fr), "courant");
        assert_eq!(name(&prior, Lang::Fr), "antérieur du 30/10/2025");
        assert_eq!(name(&prior, Lang::En), "prior from 2025-10-30");
        assert_eq!(name(&prior, Lang::De), "Voruntersuchung vom 30.10.2025");
        assert_eq!(name(&prior, Lang::It), "precedente del 30/10/2025");
        // Never « antérieur » without a date before the current one.
        assert_eq!(name(&later, Lang::Fr), "autre examen du 12/01/2027");
        assert_eq!(name(&undated, Lang::Fr), "autre examen");
        assert_eq!(
            capitalized("antérieur du 30/10/2025"),
            "Antérieur du 30/10/2025"
        );
        assert_eq!(capitalized("été"), "Été");
        assert_eq!(capitalized(""), "");
    }

    #[test]
    fn sections_follow_the_open_studies_current_first() {
        let studies = vec![
            dated("1.1", "20261030", Role::Current),
            dated("2.2", "20251030", Role::Prior),
        ];
        let tag = |uid: &str| study_tag(&studies, uid, Lang::Fr);
        assert_eq!(
            tag("2.2"),
            Some(StudyTag {
                rank: 1,
                uid: "2.2".into(),
                name: "Antérieur du 30/10/2025".into()
            })
        );
        assert_eq!(tag("9.9"), None);
        let items = vec![("2.2", 'a'), ("9.9", 'b'), ("1.1", 'c'), ("2.2", 'd')];
        let grouped = sections(items, |(uid, _)| tag(uid));
        let order: Vec<(Option<&str>, Vec<char>)> = grouped
            .iter()
            .map(|(t, list)| {
                (
                    t.as_ref().map(|t| t.uid.as_str()),
                    list.iter().map(|(_, c)| *c).collect(),
                )
            })
            .collect();
        assert_eq!(
            order,
            [
                (Some("1.1"), vec!['c']),
                (Some("2.2"), vec!['a', 'd']),
                (None, vec!['b'])
            ]
        );
    }

    fn row(uid: &str, id: &str, issuer: &str, name: &str, date: &str) -> StudySummary {
        StudySummary {
            study_uid: uid.into(),
            patient_id: id.into(),
            issuer_of_patient_id: issuer.into(),
            patient_name: name.into(),
            study_date: date.into(),
            ..StudySummary::default()
        }
    }

    fn looked(uid: &str, id: &str, issuer: &str, name: &str, date: &str) -> LookedUp {
        let summary = row(uid, id, issuer, name, date);
        LookedUp {
            uid: uid.into(),
            row: Some(StudySummary {
                issuer_of_patient_id: String::new(),
                ..summary.clone()
            }),
            header: Some(summary),
            series: Ok(vec![series(uid, &format!("{uid}.1"), 1)]),
        }
    }

    #[test]
    fn the_address_opens_four_studies_each_once() {
        let uids = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (kept, ignored) = requested(uids(&["1", "2", "1", "3", "4", "5", "6"]));
        assert_eq!(kept, uids(&["1", "2", "3", "4"]));
        assert_eq!(ignored, uids(&["5", "6"]));
        assert_eq!(requested(uids(&["1"])), (uids(&["1"]), Vec::new()));
    }

    #[test]
    fn a_study_opens_beside_the_current_only_for_its_patient() {
        let current = looked("1.1", "OXV-1", "HOSP", "DOE^JANE", "20261030");
        let same = looked("2.2", "OXV-1", "HOSP", "Doe^Jane", "20251030");
        assert_eq!(
            verdict(&current, &same),
            Verdict::Open {
                name_differs: false
            }
        );
        let renamed = looked("2.2", "OXV-1", "HOSP", "DOE^JOHN", "20251030");
        assert_eq!(
            verdict(&current, &renamed),
            Verdict::Open { name_differs: true }
        );
        // Case kept: a server matching without case brings no other patient.
        let other = looked("3.3", "oxv-1", "HOSP", "DOE^JANE", "20251030");
        assert_eq!(
            verdict(&current, &other),
            Verdict::Refused(Refusal::OtherPatient)
        );
        // The issuer only the instance gives (the IDC's QIDO withholds it).
        let elsewhere = looked("4.4", "OXV-1", "CLINIC", "DOE^JANE", "20251030");
        assert_eq!(
            verdict(&current, &elsewhere),
            Verdict::Refused(Refusal::OtherPatient)
        );
        // A row and an instance that disagree: the worst wins.
        let mut torn = looked("5.5", "OXV-1", "HOSP", "DOE^JANE", "20251030");
        torn.header.as_mut().unwrap().patient_id = "OXV-2".into();
        assert_eq!(
            verdict(&current, &torn),
            Verdict::Refused(Refusal::OtherPatient)
        );
    }

    #[test]
    fn a_study_without_patient_id_or_unread_is_not_opened() {
        let current = looked("1.1", "OXV-1", "", "DOE^JANE", "20261030");
        let anonymous = looked("2.2", " ", "", "DOE^JANE", "20251030");
        assert_eq!(
            verdict(&current, &anonymous),
            Verdict::Refused(Refusal::NoPatientId)
        );
        assert_eq!(
            verdict(&anonymous, &current),
            Verdict::Refused(Refusal::NoPatientId)
        );
        // Its first instance unread: its issuer unknown, not opened.
        let mut unread = looked("3.3", "OXV-1", "", "DOE^JANE", "20251030");
        unread.header = None;
        assert_eq!(
            verdict(&current, &unread),
            Verdict::Refused(Refusal::Unverified)
        );
        // Another patient by its row is said so even unread.
        unread.row.as_mut().unwrap().patient_id = "OXV-9".into();
        assert_eq!(
            verdict(&current, &unread),
            Verdict::Refused(Refusal::OtherPatient)
        );
        let mut empty = looked("4.4", "OXV-1", "", "DOE^JANE", "20251030");
        empty.series = Ok(Vec::new());
        assert_eq!(verdict(&current, &empty), Verdict::Missing(None));
        empty.series = Err("server answered 500".into());
        assert_eq!(
            verdict(&current, &empty),
            Verdict::Missing(Some("server answered 500".into()))
        );
    }

    #[test]
    fn admitted_studies_are_the_current_then_most_recent_first() {
        let current = looked("1.1", "OXV-1", "", "DOE^JANE", "20261030");
        let old = looked("2.2", "OXV-1", "", "DOE^JANE", "20231030");
        let undated = looked("3.3", "OXV-1", "", "DOE^JANE", "");
        let recent = looked("4.4", "OXV-1", "", "DOE^JOHN", "20251030");
        let stranger = looked("5.5", "OXV-2", "", "ROE^RICHARD", "20251030");
        let admission = admit(
            current,
            vec![old, undated, recent, stranger],
            vec!["6.6".into()],
        );
        let order: Vec<(&str, usize)> = admission
            .studies
            .iter()
            .map(|s| (s.uid(), s.colour))
            .collect();
        assert_eq!(order, [("1.1", 0), ("4.4", 1), ("2.2", 2), ("3.3", 3)]);
        assert_eq!(admission.studies[0].role, Role::Current);
        assert!(admission.studies[1..].iter().all(|s| s.role == Role::Prior));
        let ids: Vec<(&str, Option<&str>)> = admission
            .notices
            .iter()
            .map(|n| (n.testid(), n.study_uid()))
            .collect();
        assert_eq!(
            ids,
            [
                ("studies-ignored", None),
                ("patient-name-mismatch", Some("4.4")),
                ("study-refused", Some("5.5")),
            ]
        );
        assert!(!admission.notices[1].dismissible());
        assert!(admission.notices[2].dismissible());
    }

    #[test]
    fn a_study_alone_opens_as_before() {
        let alone = LookedUp {
            uid: "1.1".into(),
            row: None,
            header: None,
            series: Ok(vec![series("1.1", "a", 1)]),
        };
        let admission = admit(alone, Vec::new(), Vec::new());
        assert!(admission.notices.is_empty());
        assert_eq!(admission.studies.len(), 1);
        assert_eq!(
            admission.studies[0].summary,
            StudySummary {
                study_uid: "1.1".into(),
                ..StudySummary::default()
            }
        );
    }

    #[test]
    fn a_stack_of_another_patient_is_found_on_any_instance() {
        let instance = |id: &str, name: &str| {
            let json = oxideviewer_core::json::DicomJson::from_value(serde_json::json!({
                "0020000D": {"vr": "UI", "Value": ["2.2"]},
                "0020000E": {"vr": "UI", "Value": ["2.2.1"]},
                "00080018": {"vr": "UI", "Value": [format!("2.2.1.{id}{name}")]},
                "00100010": {"vr": "PN", "Value": [{"Alphabetic": name}]},
                "00100020": {"vr": "LO", "Value": [id]}
            }))
            .unwrap();
            oxideviewer_core::study::InstanceMeta::from_json(&json).unwrap()
        };
        let current = PatientKey {
            id: "OXV-1".into(),
            issuer: String::new(),
            name: "DOE^JANE".into(),
        };
        let same = [
            instance("OXV-1", "DOE^JANE"),
            instance("OXV-1 ", "DOE^JANE"),
        ];
        assert_eq!(foreign_patient(&current, &same), None);
        // A name written otherwise is not another patient here.
        assert_eq!(
            foreign_patient(&current, &[instance("OXV-1", "DOE^J")]),
            None
        );
        // The third image, or a video set apart, of another patient.
        let mixed = [
            instance("OXV-1", "DOE^JANE"),
            instance("OXV-1", "DOE^JANE"),
            instance("OXV-2", "ROE^RICHARD"),
        ];
        assert_eq!(foreign_patient(&current, &mixed).unwrap().id, "OXV-2");
        let video = [instance("oxv-1", "DOE^JANE")];
        let found = foreign_patient(&current, same.iter().chain(&video)).unwrap();
        assert_eq!(found.id, "oxv-1");
        // Without a Patient ID: not comparable, refused as well.
        assert!(foreign_patient(&current, &[instance("", "DOE^JANE")]).is_some());
    }

    #[test]
    fn the_summary_takes_the_issuer_of_the_first_instance() {
        let l = looked("1.1", "OXV-1", "HOSP", "DOE^JANE", "20261030");
        assert_eq!(l.row.as_ref().unwrap().issuer_of_patient_id, "");
        assert_eq!(l.summary().issuer_of_patient_id, "HOSP");
        assert_eq!(l.patient().issuer, "HOSP");
        let header_only = LookedUp { row: None, ..l };
        assert_eq!(header_only.summary().study_date, "20261030");
    }

    #[test]
    fn badges_and_notices_name_the_studies_and_patients() {
        let current = row("1.1", "OXV-1", "", "DOE^JANE", "20261030");
        let prior = row("2.2", "OXV-1", "", "DOE^JOHN", "20251030");
        let later = row("3.3", "OXV-1", "", "", "20270112");
        let undated = row("4.4", "OXV-1", "", "", "");
        assert_eq!(badge_text(&current, &current, Lang::Fr), "Courant");
        assert_eq!(
            badge_text(&prior, &current, Lang::Fr),
            "Antérieur · 30/10/2025"
        );
        assert_eq!(badge_text(&prior, &current, Lang::En), "Prior · 2025-10-30");
        assert_eq!(
            badge_text(&later, &current, Lang::Fr),
            "Autre examen · 12/01/2027"
        );
        assert_eq!(
            badge_text(&undated, &current, Lang::De),
            "Andere Untersuchung"
        );
        assert_eq!(role_word(&later, &current), "other");
        assert_eq!(role_word(&prior, &current), "prior");
        let jane = PatientKey::of_study(&current);
        assert_eq!(patient_text(&jane, Lang::Fr), "DOE, JANE (OXV-1)");
        let with_issuer = PatientKey {
            issuer: "HOSP".into(),
            ..jane.clone()
        };
        assert_eq!(
            patient_text(&with_issuer, Lang::Fr),
            "DOE, JANE (OXV-1 / HOSP)"
        );
        let nobody = PatientKey::default();
        assert_eq!(patient_text(&nobody, Lang::Fr), "sans identifiant");
        let refused = StudyNotice::Refused {
            study: row("5.5", "OXV-2", "", "ROE^RICHARD", "20251030"),
            why: Refusal::OtherPatient,
            current: jane.clone(),
            other: PatientKey {
                id: "OXV-2".into(),
                issuer: String::new(),
                name: "ROE^RICHARD".into(),
            },
            closed: false,
        };
        assert_eq!(
            notice_text(&refused, &current, Lang::Fr),
            "Examen du 30/10/2025 non ouvert : il est d'un autre patient, ROE, RICHARD (OXV-2), que l'examen courant, DOE, JANE (OXV-1)."
        );
        let renamed = StudyNotice::NameDiffers {
            study: prior.clone(),
            current: jane.clone(),
            other: PatientKey::of_study(&prior),
        };
        assert_eq!(
            notice_text(&renamed, &current, Lang::Fr),
            "Même identifiant patient, noms différents : DOE, JANE (examen courant) et DOE, JOHN (antérieur du 30/10/2025). Vérifiez qu'il s'agit du même patient."
        );
        let missing = StudyNotice::Missing {
            uid: "9.9".into(),
            error: None,
        };
        assert_eq!(
            notice_text(&missing, &current, Lang::En),
            "Study not found: 9.9."
        );
        let ignored = StudyNotice::Ignored {
            uids: vec!["7.7".into()],
        };
        assert!(notice_text(&ignored, &current, Lang::Fr).starts_with("Au plus 4 examens"));
    }

    #[test]
    fn badges_follow_the_open_studies() {
        let mut studies = vec![
            dated("1.1", "20261030", Role::Current),
            dated("2.2", "20251030", Role::Prior),
        ];
        studies[0].series = vec![series("1.1", "a", 1)];
        ordered(&mut studies);
        let badge = study_badge(&studies, "2.2", Lang::Fr).unwrap();
        assert_eq!(
            badge,
            StudyBadge {
                uid: "2.2".into(),
                role: "prior",
                colour: 1,
                text: "Antérieur · 30/10/2025".into()
            }
        );
        assert_eq!(study_badge(&studies, "1.1", Lang::Fr).unwrap().colour, 0);
        assert_eq!(study_badge(&studies, "9.9", Lang::Fr), None);
    }

    fn listed(list: &PriorList) -> Vec<&str> {
        list.rows.iter().map(|r| r.study_uid.as_str()).collect()
    }

    #[test]
    fn the_priors_panel_lists_the_patient_studies_only() {
        let current = row("1.1", "OXV-1", "HOSP", "DOE^JANE", "20261030");
        let header = row("1.1", "OXV-1", "HOSP", "DOE^JANE", "20261030");
        let patients = [
            PatientKey::of_study(&current),
            PatientKey::of_study(&header),
        ];
        let rows = vec![
            row("2.2", "OXV-1", "", "DOE^JANE", "20251030"),
            // Matched by the server without case: another patient.
            row("3.3", "oxv-1", "", "DOE^JANE", "20240101"),
            // Same ID, another issuer: another patient.
            row("4.4", "OXV-1", "CLINIC", "DOE^JANE", "20230101"),
            // No Patient ID: never listed.
            row("5.5", "", "", "DOE^JANE", "20220101"),
            // Another name under the same ID: listed (opened with the warning).
            row("6.6", "OXV-1", "HOSP", "DOE^J", "20270112"),
            // Undated, and a study listed twice.
            row("7.7", "OXV-1", "", "", ""),
            row("2.2", "OXV-1", "", "DOE^JANE", "20251030"),
            // The current study, as the server returns it.
            row("1.1", "OXV-1", "HOSP", "DOE^JANE", "20261030"),
        ];
        let list = prior_list(&current, &patients, rows);
        assert_eq!(listed(&list), ["6.6", "1.1", "2.2", "7.7"]);
        assert!(!list.truncated);
        // The current study is listed even when the server leaves it out.
        let alone = prior_list(&current, &patients, Vec::new());
        assert_eq!(listed(&alone), ["1.1"]);
        // Without a patient to compare with, nothing but the current one.
        let unknown = prior_list(&current, &[], vec![row("2.2", "OXV-1", "", "", "20251030")]);
        assert_eq!(listed(&unknown), ["1.1"]);
    }

    #[test]
    fn a_long_list_is_cut_and_says_so_the_current_kept() {
        let current = row("1.1", "OXV-1", "", "", "19900101");
        let patients = [PatientKey::of_study(&current)];
        let rows: Vec<StudySummary> = (0..=MAX_LISTED_STUDIES)
            .map(|i| row(&format!("2.{i}"), "OXV-1", "", "", "20200101"))
            .collect();
        let list = prior_list(&current, &patients, rows);
        assert!(list.truncated);
        assert_eq!(list.rows.len(), MAX_LISTED_STUDIES);
        // The oldest, cut otherwise, stays in the last place.
        assert_eq!(list.rows.last().unwrap().study_uid, "1.1");
        let exact: Vec<StudySummary> = (0..MAX_LISTED_STUDIES - 1)
            .map(|i| row(&format!("2.{i}"), "OXV-1", "", "", "20200101"))
            .collect();
        let list = prior_list(&current, &patients, exact);
        assert!(!list.truncated);
        assert_eq!(list.rows.len(), MAX_LISTED_STUDIES);
    }

    #[test]
    fn the_address_names_the_open_studies_and_keeps_the_rest() {
        let uids = ["1.1".to_owned(), "2.2".to_owned()];
        assert_eq!(
            search_with_studies("?StudyInstanceUIDs=1.1&debug=1&lang=fr", &uids),
            "?StudyInstanceUIDs=1.1,2.2&debug=1&lang=fr"
        );
        // A list written `%2C` (a launch) is replaced as well, in its place.
        assert_eq!(
            search_with_studies("?lang=de&StudyInstanceUIDs=1.1%2C2.2", &uids[..1]),
            "?lang=de&StudyInstanceUIDs=1.1"
        );
        assert_eq!(search_with_studies("", &uids), "?StudyInstanceUIDs=1.1,2.2");
        assert_eq!(
            search_with_studies("debug=1&StudyInstanceUIDs=9&StudyInstanceUIDs=8", &uids),
            "?debug=1&StudyInstanceUIDs=1.1,2.2"
        );
    }

    #[test]
    fn a_study_opened_from_the_panel_takes_its_place_and_colour() {
        let studies = OpenStudies::new(vec![dated("1.1", "20261030", Role::Current)]);
        let mut prior = dated("2.2", "20241030", Role::Prior);
        prior.series = vec![series("2.2", "b", 1)];
        assert!(studies.open(prior.clone()));
        // Once only.
        assert!(!studies.open(prior));
        let mut later = dated("3.3", "20251030", Role::Prior);
        later.series = vec![series("3.3", "c", 1)];
        assert!(studies.open(later));
        let list = studies.get();
        let order: Vec<(&str, usize)> = list.iter().map(|s| (s.uid(), s.colour)).collect();
        assert_eq!(order, [("1.1", 0), ("3.3", 1), ("2.2", 2)]);
        assert!(studies.open(dated("4.4", "20231030", Role::Prior)));
        // At most four.
        assert!(!studies.open(dated("5.5", "20221030", Role::Prior)));
        assert_eq!(studies.len(), MAX_OPEN_STUDIES);
        // Closed, the others are recoloured; the current never closes.
        assert!(studies.close("3.3").is_some());
        assert!(studies.close("1.1").is_none());
        let order: Vec<(String, usize)> = studies
            .get()
            .iter()
            .map(|s| (s.uid().to_owned(), s.colour))
            .collect();
        assert_eq!(
            order,
            [("1.1".into(), 0), ("2.2".into(), 1), ("4.4".into(), 2)]
        );
        assert_eq!(studies.study_of("b").as_deref(), Some("2.2"));
        assert_eq!(studies.study_of("c"), None);
    }

    #[test]
    fn the_current_study_is_identified_once_looked_up() {
        let studies = OpenStudies::new(vec![study("1.1", Role::Current, Vec::new())]);
        let summary = row("1.1", "OXV-1", "HOSP", "DOE^JANE", "20261030");
        let patient = PatientKey::of_study(&summary);
        // Another study's row changes nothing.
        studies.identify_current(row("9.9", "X", "", "", ""), PatientKey::default());
        assert_eq!(studies.current().unwrap().summary.patient_id, "");
        studies.identify_current(summary.clone(), patient.clone());
        let current = studies.current().unwrap();
        assert_eq!(current.summary, summary);
        assert_eq!(current.patient, patient);
    }
}
