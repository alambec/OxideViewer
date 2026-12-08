//! Key Object Selection documents (KOS, modality `KO`, PS3.3 A.35.4): a
//! few images of a study flagged under one title of CID 7010 (« Of
//! Interest », « For Teaching »…), readable by any PACS or viewer.
//!
//! - [`encode_kos`] writes one document for one title (DICOM gives a KOS a
//!   single title: several titles make several documents, which the caller
//!   puts in one series by passing the same [`KosOptions::series_uid`] and
//!   instance numbers 1..n). Content tree of TID 2010: root CONTAINER named
//!   by the title, SEPARATE, template 2010/DCMR; then the person observer
//!   (TID 1002) when known, the description (TEXT 113012) when not empty,
//!   and one unnamed `CONTAINS IMAGE` per image, with its frames and the
//!   presentation state to show it with (nested Referenced SOP Sequence).
//!   The Current Requested Procedure Evidence lists every image and every
//!   presentation state. No SR Document General attributes (Completion and
//!   Verification flags, Verifying Observer, Performed Procedure Code):
//!   that module is not part of a KOS.
//! - [`decode_kos`] reads documents written elsewhere, tolerantly: the KOS
//!   SOP Class, or an SR class whose root has template 2010; IMAGE items
//!   with or without a concept name (highdicom names them SCT 260753009
//!   « Source »), a CONTINUOUS root; COMPOSITE (and other) items counted,
//!   not listed; the images of a manifest title (113030–113035, IDC
//!   manifests hold thousands) counted, not listed; at most
//!   [`MAX_KEY_IMAGES`] key images; never a panic.

use std::collections::{BTreeSet, HashMap};

use dicom_dictionary_std::{tags, uids};
use serde::{Deserialize, Serialize};

use crate::seg::Code;
use crate::sr::decode::{open_part10, read_document, text};
use crate::sr::encode::{
    DocumentHeader, content_date_time, content_template, document_header, evidence_sequence,
    root_content, write_part10,
};
use crate::sr::{
    CompositeRef, ContentItem, ContentValue, EncodedSr, Evidence, ImageRef, Relationship, SrError,
    codes,
};
use crate::study::InstanceMeta;
use crate::uid::generate_uid;

/// SOP Class of a Key Object Selection Document.
pub const KOS_SOP_CLASS_UID: &str = uids::KEY_OBJECT_SELECTION_DOCUMENT_STORAGE;
/// TID 2010, Key Object Selection.
pub const KOS_TEMPLATE: &str = "2010";
/// Series number of the key image documents the viewer writes.
pub const KOS_SERIES_NUMBER: i32 = 405;
/// Most key images one document may hold, written or read (the images of
/// a manifest title are only counted, without limit).
pub const MAX_KEY_IMAGES: usize = 10_000;

macro_rules! titles {
    ($($variant:ident = $value:literal, $meaning:literal;)*) => {
        /// Document title of a KOS: an entry of CID 7010 « Key Object
        /// Selection Document Title » (DCM), or any other code read from a
        /// document written elsewhere (shown by its meaning, never
        /// written).
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum KeyObjectTitle {
            $(
                #[doc = concat!("DCM ", $value, " « ", $meaning, " »")]
                $variant,
            )*
            /// A title outside CID 7010.
            Other(Code),
        }

        impl KeyObjectTitle {
            /// Every title of CID 7010, in the order of the CID.
            pub const CID_7010: &'static [KeyObjectTitle] = &[$(KeyObjectTitle::$variant,)*];

            /// Code value and DICOM meaning of a CID 7010 title.
            fn entry(&self) -> Option<(&'static str, &'static str)> {
                match self {
                    $(KeyObjectTitle::$variant => Some(($value, $meaning)),)*
                    KeyObjectTitle::Other(_) => None,
                }
            }

            fn from_value(value: &str) -> Option<KeyObjectTitle> {
                match value {
                    $($value => Some(KeyObjectTitle::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

// CID 7010 as pydicom 3.0.2 lists it (checked at task 0 of the BF-26 plan).
titles! {
    OfInterest = "113000", "Of Interest";
    RejectedForQualityReasons = "113001", "Rejected for Quality Reasons";
    ForReferringProvider = "113002", "For Referring Provider";
    ForSurgery = "113003", "For Surgery";
    ForTeaching = "113004", "For Teaching";
    ForConference = "113005", "For Conference";
    ForTherapy = "113006", "For Therapy";
    ForPatient = "113007", "For Patient";
    ForPeerReview = "113008", "For Peer Review";
    ForResearch = "113009", "For Research";
    QualityIssue = "113010", "Quality Issue";
    BestInSet = "113013", "Best In Set";
    ForPrinting = "113018", "For Printing";
    ForReportAttachment = "113020", "For Report Attachment";
    ForLitigation = "113021", "For Litigation";
    CollectionOfPresentationStates = "113022", "Collection of Presentation States";
    Manifest = "113030", "Manifest";
    SignedManifest = "113031", "Signed Manifest";
    CompleteStudyContent = "113032", "Complete Study Content";
    SignedCompleteStudyContent = "113033", "Signed Complete Study Content";
    CompleteAcquisitionContent = "113034", "Complete Acquisition Content";
    SignedCompleteAcquisitionContent = "113035", "Signed Complete Acquisition Content";
    GroupOfFramesForDisplay = "113036", "Group of Frames for Display";
    RejectedForPatientSafetyReasons = "113037", "Rejected for Patient Safety Reasons";
    IncorrectModalityWorklistEntry = "113038", "Incorrect Modality Worklist Entry";
    DataRetentionPolicyExpired = "113039", "Data Retention Policy Expired";
    ForRtWorkflow = "128180", "For RT Workflow";
    DiagnosticSourceImages = "128181", "Diagnostic Source Images";
    SegmentationResult = "128182", "Segmentation Result";
    RegistrationResult = "128183", "Registration Result";
    PrePlanningResult = "128184", "Pre-Planning Result";
    RtPrescriptionResult = "128185", "RT Prescription Result";
    DoseCalculationImageSeries = "128186", "Dose Calculation Image Series";
    CoordinateAlignmentImageSeries = "128187", "Coordinate Alignment Image Series";
    RtTreatmentSimulationResult = "128188", "RT Treatment Simulation Result";
    RtPlanningResult = "128189", "RT Planning Result";
    DosimetricResult = "128190", "Dosimetric Result";
    PatientSetupVerificationResult = "128191", "Patient Setup Verification Result";
    RtTreatmentSessionResult = "128192", "RT Treatment Session Result";
    RtTreatmentCourseSummary = "128193", "RT Treatment Course Summary";
    RtTreatmentQaResult = "128194", "RT Treatment QA Result";
    ForDiagnosis = "128195", "For Diagnosis";
    ForSegmentation = "128196", "For Segmentation";
    ForRtPrescription = "128197", "For RT Prescription";
    ForRtTreatmentPlanning = "128198", "For RT Treatment Planning";
    ForPlanComparison = "128199", "For Plan Comparison";
    ForRtPlanSummation = "128200", "For RT Plan Summation";
    ForPhysicianReview = "128201", "For Physician Review";
    ForPhysicistReview = "128202", "For Physicist Review";
    ForTumorBoard = "128203", "For Tumor Board";
    ForPlanQualityAssurance = "128204", "For Plan Quality Assurance";
    ForMachineQualityAssurance = "128205", "For Machine Quality Assurance";
    ForPatientSetupVerification = "128206", "For Patient Setup Verification";
    ForClinicalTrialSubmission = "128207", "For Clinical Trial Submission";
    ForTumorRegistry = "128208", "For Tumor Registry";
    RtWorkflowInputUsed = "128209", "RT Workflow Input Used";
    RtPrescriptionInputUsed = "128210", "RT Prescription Input Used";
    RtTreatmentPlanningInputUsed = "128211", "RT Treatment Planning Input Used";
    RtPlanSummationInputUsed = "128212", "RT Plan Summation Input Used";
    PhysicianReviewInputUsed = "128213", "Physician Review Input Used";
    PhysicistReviewInputUsed = "128214", "Physicist Review Input Used";
    PlanQualityAssuranceInputUsed = "128215", "Plan Quality Assurance Input Used";
    MachineQualityAssuranceInputUsed = "128216", "Machine Quality Assurance Input Used";
    PatientSetupVerificationInputUsed = "128217", "Patient Setup Verification Input Used";
    DiagnosisInputUsed = "128218", "Diagnosis Input Used";
    ContouringInputUsed = "128219", "Contouring Input Used";
    PlanComparisonInputUsed = "128220", "Plan Comparison Input Used";
    TumorBoardInputUsed = "128221", "Tumor Board Input Used";
    TumorRegistryInputUsed = "128222", "Tumor Registry Input Used";
    ClinicalTrialSubmissionInputUsed = "128223", "Clinical Trial Submission Input Used";
    ForTeachingFileExport = "128710", "For Teaching File Export";
    ForClinicalTrialExport = "128711", "For Clinical Trial Export";
    ForResearchCollectionExport = "128713", "For Research Collection Export";
    ForPublicationExport = "128714", "For Publication Export";
    RtvRendition = "130370", "RTV Rendition";
    RtvAudioAndVideoRendition = "130371", "RTV Audio and Video Rendition";
    RtvStereoVideoRendition = "130372", "RTV Stereo Video Rendition";
    RtvAudioAndStereoVideoRendition = "130373", "RTV Audio and Stereo Video Rendition";
}

/// The titles offered when marking images, in the order of the menu and of
/// the documents written (decision 2 of the BF-26 plan).
const OFFERED: [KeyObjectTitle; 9] = [
    KeyObjectTitle::OfInterest,
    KeyObjectTitle::ForReportAttachment,
    KeyObjectTitle::ForTeaching,
    KeyObjectTitle::ForConference,
    KeyObjectTitle::ForSurgery,
    KeyObjectTitle::ForTherapy,
    KeyObjectTitle::ForResearch,
    KeyObjectTitle::ForReferringProvider,
    KeyObjectTitle::BestInSet,
];

// The variants come from a macro: `#[default]` cannot mark the first one.
#[allow(clippy::derivable_impls)]
impl Default for KeyObjectTitle {
    fn default() -> Self {
        KeyObjectTitle::OfInterest
    }
}

impl KeyObjectTitle {
    /// The titles offered when marking images, in menu order (« Of
    /// Interest » first, the default).
    pub fn offered() -> &'static [KeyObjectTitle] {
        &OFFERED
    }

    /// The title of `code`: a CID 7010 entry when its scheme is DCM and its
    /// value one of the CID (whatever its meaning), else `Other`.
    pub fn from_code(code: &Code) -> KeyObjectTitle {
        if code.scheme.trim() == "DCM"
            && let Some(title) = KeyObjectTitle::from_value(code.value.trim())
        {
            return title;
        }
        KeyObjectTitle::Other(code.clone())
    }

    /// The title of a CID 7010 code value (`113000`…), `None` outside the
    /// CID.
    pub fn from_code_value(value: &str) -> Option<KeyObjectTitle> {
        KeyObjectTitle::from_value(value.trim())
    }

    /// Its code: DCM with the DICOM meaning for a CID 7010 title, the code
    /// read for another one.
    pub fn code(&self) -> Code {
        match (self.entry(), self) {
            (Some((value, meaning)), _) => Code::new(value, "DCM", meaning),
            (None, KeyObjectTitle::Other(code)) => code.clone(),
            (None, _) => unreachable!("every variant but Other is in CID 7010"),
        }
    }

    /// Its DICOM meaning (English), or for a title outside CID 7010 its
    /// Code Meaning (its code value when the meaning is empty).
    pub fn meaning(&self) -> &str {
        match (self.entry(), self) {
            (Some((_, meaning)), _) => meaning,
            (None, KeyObjectTitle::Other(code)) if !code.meaning.trim().is_empty() => &code.meaning,
            (None, KeyObjectTitle::Other(code)) => &code.value,
            (None, _) => unreachable!("every variant but Other is in CID 7010"),
        }
    }

    /// Whether it is a title of CID 7010 (only those are written).
    pub fn is_cid_7010(&self) -> bool {
        self.entry().is_some()
    }

    /// Whether it is offered when marking images.
    pub fn is_offered(&self) -> bool {
        OFFERED.contains(self)
    }

    /// A rejection note of IHE IOCM (113001, 113037, 113038, 113039): the
    /// images it lists were rejected (they stay shown by the viewer).
    pub fn is_rejection(&self) -> bool {
        matches!(
            self,
            KeyObjectTitle::RejectedForQualityReasons
                | KeyObjectTitle::RejectedForPatientSafetyReasons
                | KeyObjectTitle::IncorrectModalityWorklistEntry
                | KeyObjectTitle::DataRetentionPolicyExpired
        )
    }

    /// A manifest (113030 to 113035): it lists the content of a study or of
    /// an acquisition, not key images; [`decode_kos`] counts its images in
    /// [`KosDocument::manifest_images`] instead of listing them.
    pub fn is_manifest(&self) -> bool {
        matches!(
            self,
            KeyObjectTitle::Manifest
                | KeyObjectTitle::SignedManifest
                | KeyObjectTitle::CompleteStudyContent
                | KeyObjectTitle::SignedCompleteStudyContent
                | KeyObjectTitle::CompleteAcquisitionContent
                | KeyObjectTitle::SignedCompleteAcquisitionContent
        )
    }

    /// Sort key: the offered titles in menu order, then the other CID 7010
    /// titles in the order of the CID, then the titles outside it (by code
    /// value, scheme and meaning).
    pub fn rank(&self) -> (usize, String) {
        if let Some(i) = OFFERED.iter().position(|t| t == self) {
            return (i, String::new());
        }
        if let Some(i) = KeyObjectTitle::CID_7010.iter().position(|t| t == self) {
            return (OFFERED.len() + i, String::new());
        }
        let code = self.code();
        (
            OFFERED.len() + KeyObjectTitle::CID_7010.len(),
            format!("{}\u{0}{}\u{0}{}", code.value, code.scheme, code.meaning),
        )
    }
}

/// One image of a KOS: the instance (with its study and series, for the
/// evidence), its frames and the presentation state to show it with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyImageRef {
    /// Study, series, SOP class and instance of the image. Read back, its
    /// study and series come from the document's evidence: empty when the
    /// evidence does not list the image.
    pub image: Evidence,
    /// 1-based frames of a multi-frame image; empty: the whole instance.
    pub frames: Vec<u32>,
    /// Presentation state (GSPS…) to display the image with (IHE KIN);
    /// study and series as for `image`.
    pub presentation: Option<Evidence>,
}

/// Descriptive attributes of a KOS.
#[derive(Debug, Clone, PartialEq)]
pub struct KosOptions {
    /// Series of the document: the same for every document of one save
    /// (one per title). Empty: a new series (its UID in
    /// [`EncodedSr::series_uid`]).
    pub series_uid: String,
    pub series_number: i32,
    pub series_description: String,
    /// 1..n within the series.
    pub instance_number: i32,
    /// `YYYYMMDD` / `HHMMSS`; empty means the source study date and time.
    pub content_date: String,
    pub content_time: String,
    pub institution: Option<String>,
    /// The person who selected the images (written in DICOM form, see
    /// `crate::person`); no observer at all when `None` or unreadable.
    pub observer: Option<String>,
}

impl Default for KosOptions {
    fn default() -> Self {
        KosOptions {
            series_uid: String::new(),
            series_number: KOS_SERIES_NUMBER,
            series_description: "Images clés".into(),
            instance_number: 1,
            content_date: String::new(),
            content_time: String::new(),
            institution: None,
            observer: None,
        }
    }
}

/// A decoded KOS.
#[derive(Debug, Clone, PartialEq)]
pub struct KosDocument {
    pub title: KeyObjectTitle,
    /// The Key Object Description (TEXT 113012), if any and not blank.
    pub description: Option<String>,
    /// The person observer's name (PN as written, `Family^Given`).
    pub observer: Option<String>,
    /// Key images, in document order (empty for a manifest title).
    pub images: Vec<KeyImageRef>,
    /// IMAGE items of a manifest title: counted, not listed.
    pub manifest_images: usize,
    /// Other references under the root (COMPOSITE, WAVEFORM): counted, not
    /// listed. Other content (comments, language…) is ignored.
    pub others: usize,
    pub study_uid: String,
    pub series_uid: String,
    pub sop_uid: String,
    pub sop_class_uid: String,
    pub series_number: Option<i32>,
    pub series_description: String,
    pub instance_number: Option<i32>,
    pub content_date: Option<String>,
    pub content_time: Option<String>,
    /// Instances listed in the evidence sequences.
    pub evidence: Vec<Evidence>,
}

impl KosDocument {
    /// What the document references that is not listed in `images`: the
    /// images of a manifest and the other items.
    pub fn unlisted(&self) -> usize {
        self.manifest_images + self.others
    }
}

fn valid_ref(e: &Evidence) -> bool {
    [
        &e.study_uid,
        &e.series_uid,
        &e.sop_class_uid,
        &e.sop_instance_uid,
    ]
    .iter()
    .all(|uid| !uid.trim().is_empty())
}

/// Encodes one Key Object Selection Document titled `title`, listing
/// `images` in this order, in the study of `source` (whose patient and
/// study attributes are copied), in the series and with the instance
/// number of `options`. `description` is written when not blank.
///
/// Refused: no image ([`SrError::NoKeyImage`]), more than
/// [`MAX_KEY_IMAGES`] ([`SrError::TooManyKeyImages`]), a title outside CID
/// 7010, a reference without its four UIDs or with frame 0
/// ([`SrError::Unsupported`]), a refused UID root ([`SrError::Uid`]).
pub fn encode_kos(
    title: &KeyObjectTitle,
    images: &[KeyImageRef],
    description: &str,
    source: &InstanceMeta,
    options: &KosOptions,
) -> Result<EncodedSr, SrError> {
    crate::uid::check_uid_root()?;
    if images.is_empty() {
        return Err(SrError::NoKeyImage);
    }
    if images.len() > MAX_KEY_IMAGES {
        return Err(SrError::TooManyKeyImages(images.len()));
    }
    if !title.is_cid_7010() {
        return Err(SrError::Unsupported(format!(
            "titre hors de la CID 7010 : {}",
            title.meaning()
        )));
    }
    for r in images {
        if !valid_ref(&r.image) || r.presentation.as_ref().is_some_and(|p| !valid_ref(p)) {
            return Err(SrError::Unsupported(
                "image clé sans UID d'étude, de série, de classe ou d'instance".into(),
            ));
        }
        if r.frames.contains(&0) {
            return Err(SrError::Unsupported(
                "frame 0 (les frames commencent à 1)".into(),
            ));
        }
    }

    let mut children = Vec::new();
    if let Some(person) = options
        .observer
        .as_deref()
        .filter(|p| crate::person::dicom_person_name(p).is_some())
    {
        children.extend(crate::sr::tid1500::observer_context(Some(person)));
    }
    let description = description.trim();
    if !description.is_empty() {
        children.push(ContentItem::new(
            Relationship::Contains,
            codes::key_object_description(),
            ContentValue::Text(description.to_owned()),
        ));
    }
    children.extend(images.iter().map(|r| ContentItem {
        relationship: Relationship::Contains,
        concept: None,
        value: ContentValue::Image(ImageRef {
            sop_class_uid: r.image.sop_class_uid.clone(),
            sop_instance_uid: r.image.sop_instance_uid.clone(),
            frames: r.frames.clone(),
            segment: None,
            presentation: r.presentation.as_ref().map(|p| CompositeRef {
                sop_class_uid: p.sop_class_uid.clone(),
                sop_instance_uid: p.sop_instance_uid.clone(),
            }),
        }),
        continuous: false,
        children: Vec::new(),
    }));
    let root = ContentItem::container(Relationship::Contains, title.code(), children);
    let evidence: Vec<Evidence> = images
        .iter()
        .flat_map(|r| std::iter::once(&r.image).chain(&r.presentation))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let content = root_content(&root)?;
    let (content_date, content_time) =
        content_date_time(source, &options.content_date, &options.content_time);
    let series_uid = if options.series_uid.trim().is_empty() {
        generate_uid()
    } else {
        options.series_uid.trim().to_owned()
    };
    let sop_uid = generate_uid();
    let mut elements = document_header(
        source,
        &DocumentHeader {
            sop_class_uid: KOS_SOP_CLASS_UID,
            modality: "KO",
            series_uid: &series_uid,
            sop_uid: &sop_uid,
            series_number: options.series_number,
            series_description: &options.series_description,
            instance_number: options.instance_number,
            content_date: &content_date,
            content_time: &content_time,
            institution: options.institution.as_deref(),
        },
    );
    elements.push(evidence_sequence(&evidence));
    elements.push(content_template(KOS_TEMPLATE));
    elements.extend(content);
    Ok(EncodedSr {
        part10: write_part10(elements)?,
        series_uid,
        sop_uid,
    })
}

/// Decodes a Key Object Selection Document (Part 10, with or without
/// preamble): the KOS SOP Class, or any SR whose root names template 2010.
pub fn decode_kos(part10: &[u8]) -> Result<KosDocument, SrError> {
    let obj = open_part10(part10)?;
    let doc = read_document(&obj);
    if doc.header.sop_class_uid != KOS_SOP_CLASS_UID
        && doc.template.as_deref().map(str::trim) != Some(KOS_TEMPLATE)
    {
        return Err(SrError::Unsupported(
            "ce n'est pas un document de sélection d'images clés (KOS)".into(),
        ));
    }
    let root = &doc.root;
    let title = match (&root.value, &root.concept) {
        (ContentValue::Container, Some(code)) => KeyObjectTitle::from_code(code),
        _ => {
            return Err(SrError::Unsupported(
                "KOS sans titre (la racine doit être un CONTAINER nommé)".into(),
            ));
        }
    };
    let manifest = title.is_manifest();
    let located: HashMap<&str, &Evidence> = doc
        .evidence
        .iter()
        .map(|e| (e.sop_instance_uid.as_str(), e))
        .collect();
    let locate = |sop_class_uid: &str, sop_uid: &str| match located.get(sop_uid) {
        Some(e) => Evidence {
            sop_class_uid: if sop_class_uid.is_empty() {
                e.sop_class_uid.clone()
            } else {
                sop_class_uid.to_owned()
            },
            ..(*e).clone()
        },
        None => Evidence {
            study_uid: String::new(),
            series_uid: String::new(),
            sop_class_uid: sop_class_uid.to_owned(),
            sop_instance_uid: sop_uid.to_owned(),
        },
    };

    let mut description = None;
    let mut observer = None;
    let mut images = Vec::new();
    let mut manifest_images = 0;
    let mut others = 0;
    for item in &root.children {
        match (&item.relationship, &item.value) {
            (Relationship::HasObsContext, ContentValue::PersonName(name))
                if item.is(&codes::person_observer_name()) =>
            {
                if observer.is_none() && !name.trim().is_empty() {
                    observer = Some(name.trim().to_owned());
                }
            }
            (Relationship::HasObsContext, _) => {}
            (_, ContentValue::Text(t)) if item.is(&codes::key_object_description()) => {
                if description.is_none() && !t.trim().is_empty() {
                    description = Some(t.trim().to_owned());
                }
            }
            (_, ContentValue::Image(r)) if !r.sop_instance_uid.trim().is_empty() => {
                if manifest {
                    manifest_images += 1;
                    continue;
                }
                if images.len() == MAX_KEY_IMAGES {
                    return Err(SrError::TooManyKeyImages(MAX_KEY_IMAGES + 1));
                }
                images.push(KeyImageRef {
                    image: locate(&r.sop_class_uid, &r.sop_instance_uid),
                    frames: r.frames.iter().copied().filter(|&f| f > 0).collect(),
                    presentation: r
                        .presentation
                        .as_ref()
                        .map(|p| locate(&p.sop_class_uid, &p.sop_instance_uid)),
                });
            }
            // Other references (COMPOSITE: an SR, a SEG…; WAVEFORM):
            // counted; other content (language, comments…) is not a
            // reference.
            (_, ContentValue::Composite(_)) => others += 1,
            (_, ContentValue::Other(t)) if t == "WAVEFORM" => others += 1,
            _ => {}
        }
    }
    Ok(KosDocument {
        title,
        description,
        observer,
        images,
        manifest_images,
        others,
        series_number: obj
            .element(tags::SERIES_NUMBER)
            .ok()
            .and_then(|e| e.to_int::<i32>().ok()),
        sop_class_uid: text(&obj, tags::SOP_CLASS_UID).unwrap_or_default(),
        study_uid: doc.study_uid,
        series_uid: doc.series_uid,
        sop_uid: doc.sop_instance_uid,
        series_description: doc.series_description,
        instance_number: doc.header.instance_number,
        content_date: doc.header.content_date,
        content_time: doc.header.content_time,
        evidence: doc.evidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::seg::encode::Element;
    use crate::sr::tid1500::measurement_report;
    use crate::sr::{SrOptions, encode_sr};
    use dicom_core::Tag;
    use dicom_object::InMemDicomObject;
    use serde_json::json;

    const CT: &str = "1.2.840.10008.5.1.4.1.1.2";
    const RTDOSE: &str = "1.2.840.10008.5.1.4.1.1.481.2";
    const GSPS: &str = "1.2.840.10008.5.1.4.1.1.11.1";
    const STUDY: &str = "1.2.3";
    const SERIES: &str = "1.2.3.4";

    fn source() -> InstanceMeta {
        InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": [STUDY]},
                "0020000E": {"vr": "UI", "Value": [SERIES]},
                "00080018": {"vr": "UI", "Value": ["1.2.3.4.5"]},
                "00080016": {"vr": "UI", "Value": [CT]},
                "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^Jane"}]},
                "00100020": {"vr": "LO", "Value": ["PID-1"]},
                "00080020": {"vr": "DA", "Value": ["20261030"]},
                "00080030": {"vr": "TM", "Value": ["101500"]},
                "00080060": {"vr": "CS", "Value": ["CT"]}
            }))
            .unwrap(),
        )
        .unwrap()
    }

    fn instance(series: &str, class: &str, sop: &str) -> Evidence {
        Evidence {
            study_uid: STUDY.into(),
            series_uid: series.into(),
            sop_class_uid: class.into(),
            sop_instance_uid: sop.into(),
        }
    }

    fn slice(n: u32) -> KeyImageRef {
        KeyImageRef {
            image: instance(SERIES, CT, &format!("1.2.3.4.{n}")),
            frames: Vec::new(),
            presentation: None,
        }
    }

    /// A slice, frame 7 of an RT Dose, and a slice with a presentation state.
    fn three_images() -> Vec<KeyImageRef> {
        vec![
            slice(10),
            KeyImageRef {
                image: instance("1.2.3.7", RTDOSE, "1.2.3.7.1"),
                frames: vec![7],
                presentation: None,
            },
            KeyImageRef {
                presentation: Some(instance("1.2.3.8", GSPS, "1.2.3.8.1")),
                ..slice(32)
            },
        ]
    }

    fn encode(title: &KeyObjectTitle, images: &[KeyImageRef], options: &KosOptions) -> Vec<u8> {
        encode_kos(title, images, "Sphères du fantôme", &source(), options)
            .unwrap()
            .part10
    }

    fn written() -> Vec<u8> {
        encode(
            &KeyObjectTitle::OfInterest,
            &three_images(),
            &KosOptions {
                observer: Some("Martin^Jean".into()),
                ..KosOptions::default()
            },
        )
    }

    fn open(bytes: &[u8]) -> InMemDicomObject {
        open_part10(bytes).unwrap()
    }

    fn str_of(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
        text(obj, tag)
    }

    fn items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
        obj.element(tag).ok().and_then(|e| e.items()).unwrap_or(&[])
    }

    /// An SR-like Part 10 file written by hand: header of `source()`, the
    /// given class, modality, template and root.
    fn custom(
        sop_class: &str,
        modality: &str,
        template: Option<&str>,
        root: &ContentItem,
        evidence: &[Evidence],
        extra: Vec<Element>,
    ) -> Vec<u8> {
        let mut elements = document_header(
            &source(),
            &DocumentHeader {
                sop_class_uid: sop_class,
                modality,
                series_uid: "1.2.3.99",
                sop_uid: "1.2.3.99.1",
                series_number: 7,
                series_description: "Autre",
                instance_number: 3,
                content_date: "20261101",
                content_time: "080000",
                institution: None,
            },
        );
        elements.push(evidence_sequence(evidence));
        if let Some(t) = template {
            elements.push(content_template(t));
        }
        elements.extend(extra);
        elements.extend(root_content(root).unwrap());
        write_part10(elements).unwrap()
    }

    fn image_item(concept: Option<Code>, r: &KeyImageRef) -> ContentItem {
        ContentItem {
            relationship: Relationship::Contains,
            concept,
            value: ContentValue::Image(ImageRef {
                sop_class_uid: r.image.sop_class_uid.clone(),
                sop_instance_uid: r.image.sop_instance_uid.clone(),
                frames: r.frames.clone(),
                segment: None,
                presentation: r.presentation.as_ref().map(|p| CompositeRef {
                    sop_class_uid: p.sop_class_uid.clone(),
                    sop_instance_uid: p.sop_instance_uid.clone(),
                }),
            }),
            continuous: false,
            children: Vec::new(),
        }
    }

    // --- Titles -----------------------------------------------------------

    #[test]
    fn offered_titles_are_those_of_the_plan_in_menu_order() {
        let codes: Vec<String> = KeyObjectTitle::offered()
            .iter()
            .map(|t| t.code().value)
            .collect();
        assert_eq!(
            codes,
            [
                "113000", "113020", "113004", "113005", "113003", "113006", "113009", "113002",
                "113013"
            ]
        );
        assert_eq!(KeyObjectTitle::default(), KeyObjectTitle::OfInterest);
        assert!(
            KeyObjectTitle::offered().iter().all(|t| t.is_offered()
                && t.is_cid_7010()
                && !t.is_rejection()
                && !t.is_manifest())
        );
        assert_eq!(KeyObjectTitle::ForTeaching.meaning(), "For Teaching");
    }

    #[test]
    fn every_cid_7010_title_round_trips_through_its_code() {
        assert_eq!(KeyObjectTitle::CID_7010.len(), 78);
        let mut values = BTreeSet::new();
        for title in KeyObjectTitle::CID_7010 {
            let code = title.code();
            assert_eq!(code.scheme, "DCM");
            assert!(values.insert(code.value.clone()), "{} twice", code.value);
            assert_eq!(&KeyObjectTitle::from_code(&code), title);
            // The meaning read does not matter, only value and scheme.
            let other_meaning = Code::new(&code.value, "DCM", "autre chose");
            assert_eq!(&KeyObjectTitle::from_code(&other_meaning), title);
            assert_eq!(title.meaning(), code.meaning);
        }
        let ranks: Vec<_> = KeyObjectTitle::CID_7010
            .iter()
            .map(KeyObjectTitle::rank)
            .collect();
        assert_eq!(ranks.iter().collect::<BTreeSet<_>>().len(), ranks.len());
        assert!(KeyObjectTitle::OfInterest.rank() < KeyObjectTitle::BestInSet.rank());
        assert!(KeyObjectTitle::BestInSet.rank() < KeyObjectTitle::Manifest.rank());
    }

    #[test]
    fn titles_outside_the_cid_are_other_and_shown_by_their_meaning() {
        let private = Code::new("KEY1", "99LOCAL", "Images du staff");
        let title = KeyObjectTitle::from_code(&private);
        assert_eq!(title, KeyObjectTitle::Other(private.clone()));
        assert_eq!(title.meaning(), "Images du staff");
        assert!(!title.is_cid_7010());
        assert!(title.rank() > KeyObjectTitle::RtvAudioAndStereoVideoRendition.rank());
        // A CID value under another scheme is not the CID's title.
        let scheme = Code::new("113000", "SCT", "Of Interest");
        assert_eq!(
            KeyObjectTitle::from_code(&scheme),
            KeyObjectTitle::Other(scheme)
        );
        assert_eq!(
            KeyObjectTitle::Other(Code::new("X", "99LOCAL", " ")).meaning(),
            "X"
        );
        assert_eq!(
            KeyObjectTitle::from_code_value(" 113004 "),
            Some(KeyObjectTitle::ForTeaching)
        );
        assert_eq!(KeyObjectTitle::from_code_value("126000"), None);
    }

    #[test]
    fn rejection_and_manifest_titles_are_flagged() {
        let rejections: Vec<&str> = KeyObjectTitle::CID_7010
            .iter()
            .filter(|t| t.is_rejection())
            .map(|t| t.entry().unwrap().0)
            .collect();
        assert_eq!(rejections, ["113001", "113037", "113038", "113039"]);
        let manifests: Vec<&str> = KeyObjectTitle::CID_7010
            .iter()
            .filter(|t| t.is_manifest())
            .map(|t| t.entry().unwrap().0)
            .collect();
        assert_eq!(
            manifests,
            ["113030", "113031", "113032", "113033", "113034", "113035"]
        );
    }

    #[test]
    fn titles_serialize_for_the_draft() {
        for title in [
            KeyObjectTitle::ForConference,
            KeyObjectTitle::Other(Code::new("KEY1", "99LOCAL", "Staff")),
        ] {
            let json = serde_json::to_string(&title).unwrap();
            assert_eq!(
                serde_json::from_str::<KeyObjectTitle>(&json).unwrap(),
                title
            );
        }
    }

    // --- Round trip -------------------------------------------------------

    #[test]
    fn round_trip_keeps_title_description_and_images() {
        let options = KosOptions {
            series_uid: "1.2.3.50".into(),
            instance_number: 2,
            content_date: "20261122".into(),
            content_time: "143000".into(),
            institution: Some("CHU Exemple".into()),
            ..KosOptions::default()
        };
        let encoded = encode_kos(
            &KeyObjectTitle::ForTeaching,
            &three_images(),
            "  Sphères du fantôme ",
            &source(),
            &options,
        )
        .unwrap();
        assert_eq!(encoded.series_uid, "1.2.3.50");
        let doc = decode_kos(&encoded.part10).unwrap();
        assert_eq!(doc.title, KeyObjectTitle::ForTeaching);
        assert_eq!(doc.description.as_deref(), Some("Sphères du fantôme"));
        assert_eq!(doc.images, three_images());
        assert_eq!(doc.images[1].frames, vec![7]);
        assert_eq!(
            doc.images[2]
                .presentation
                .as_ref()
                .unwrap()
                .sop_instance_uid,
            "1.2.3.8.1"
        );
        assert_eq!((doc.manifest_images, doc.others, doc.unlisted()), (0, 0, 0));
        assert_eq!(doc.study_uid, STUDY);
        assert_eq!(doc.series_uid, "1.2.3.50");
        assert_eq!(doc.sop_uid, encoded.sop_uid);
        assert_eq!(doc.sop_class_uid, KOS_SOP_CLASS_UID);
        assert_eq!(doc.series_number, Some(KOS_SERIES_NUMBER));
        assert_eq!(doc.series_description, "Images clés");
        assert_eq!(doc.instance_number, Some(2));
        assert_eq!(doc.content_date.as_deref(), Some("20261122"));
        assert_eq!(doc.content_time.as_deref(), Some("143000"));
        assert_eq!(doc.observer, None);
        // The study date and time when none is given.
        let doc = decode_kos(&written()).unwrap();
        assert_eq!(doc.content_date.as_deref(), Some("20261030"));
        assert_eq!(doc.content_time.as_deref(), Some("101500"));
        // A blank description is not written.
        let bare = encode_kos(
            &KeyObjectTitle::OfInterest,
            &[slice(1)],
            " ",
            &source(),
            &KosOptions::default(),
        )
        .unwrap();
        let doc = decode_kos(&bare.part10).unwrap();
        assert_eq!(doc.description, None);
        assert!(
            open(&bare.part10)
                .element(tags::CONTENT_SEQUENCE)
                .unwrap()
                .items()
                .unwrap()
                .iter()
                .all(|i| str_of(i, tags::VALUE_TYPE).as_deref() == Some("IMAGE"))
        );
    }

    #[test]
    fn observer_is_written_when_known() {
        let doc = decode_kos(&written()).unwrap();
        assert_eq!(doc.observer.as_deref(), Some("Martin^Jean"));
        let obj = open(&written());
        let context: Vec<_> = items(&obj, tags::CONTENT_SEQUENCE)
            .iter()
            .filter(|i| str_of(i, tags::RELATIONSHIP_TYPE).as_deref() == Some("HAS OBS CONTEXT"))
            .collect();
        assert_eq!(context.len(), 2, "Observer Type and Person Observer Name");
        // An e-mail address becomes a DICOM name; nothing for an unknown one.
        let named = encode(
            &KeyObjectTitle::OfInterest,
            &[slice(1)],
            &KosOptions {
                observer: Some("jeanne.dupont@example.org".into()),
                ..KosOptions::default()
            },
        );
        assert_eq!(
            decode_kos(&named).unwrap().observer,
            crate::person::dicom_person_name("jeanne.dupont@example.org")
        );
        for observer in [None, Some("   ".to_string())] {
            let bytes = encode(
                &KeyObjectTitle::OfInterest,
                &[slice(1)],
                &KosOptions {
                    observer,
                    ..KosOptions::default()
                },
            );
            assert_eq!(decode_kos(&bytes).unwrap().observer, None);
            assert!(
                items(&open(&bytes), tags::CONTENT_SEQUENCE)
                    .iter()
                    .all(|i| {
                        str_of(i, tags::RELATIONSHIP_TYPE).as_deref() != Some("HAS OBS CONTEXT")
                    })
            );
        }
    }

    // --- Conformance (read with dicom-object, not decode_kos) --------------

    #[test]
    fn kos_has_its_sop_class_modality_and_template() {
        let bytes = written();
        assert_eq!(&bytes[128..132], b"DICM");
        let obj = open(&bytes);
        assert_eq!(
            str_of(&obj, tags::SOP_CLASS_UID).unwrap(),
            "1.2.840.10008.5.1.4.1.1.88.59"
        );
        assert_eq!(str_of(&obj, tags::MODALITY).unwrap(), "KO");
        assert_eq!(
            str_of(&obj, tags::SPECIFIC_CHARACTER_SET).unwrap(),
            "ISO_IR 192"
        );
        assert_eq!(str_of(&obj, tags::SERIES_NUMBER).unwrap(), "405");
        assert_eq!(str_of(&obj, tags::INSTANCE_NUMBER).unwrap(), "1");
        assert_eq!(str_of(&obj, tags::STUDY_INSTANCE_UID).unwrap(), STUDY);
        assert_eq!(str_of(&obj, tags::PATIENT_ID).unwrap(), "PID-1");
        assert!(str_of(&obj, tags::CONTENT_DATE).is_some());
        assert!(str_of(&obj, tags::CONTENT_TIME).is_some());
        assert_eq!(str_of(&obj, tags::VALUE_TYPE).unwrap(), "CONTAINER");
        assert_eq!(
            str_of(&obj, tags::CONTINUITY_OF_CONTENT).unwrap(),
            "SEPARATE"
        );
        let template = &items(&obj, tags::CONTENT_TEMPLATE_SEQUENCE)[0];
        assert_eq!(str_of(template, tags::TEMPLATE_IDENTIFIER).unwrap(), "2010");
        assert_eq!(str_of(template, tags::MAPPING_RESOURCE).unwrap(), "DCMR");
        let title = &items(&obj, tags::CONCEPT_NAME_CODE_SEQUENCE)[0];
        assert_eq!(str_of(title, tags::CODE_VALUE).unwrap(), "113000");
        assert_eq!(
            str_of(title, tags::CODING_SCHEME_DESIGNATOR).unwrap(),
            "DCM"
        );
        assert_eq!(str_of(title, tags::CODE_MEANING).unwrap(), "Of Interest");
        // The description, TID 2010 row 3.
        let description = items(&obj, tags::CONTENT_SEQUENCE)
            .iter()
            .find(|i| str_of(i, tags::VALUE_TYPE).as_deref() == Some("TEXT"))
            .unwrap();
        let name = &items(description, tags::CONCEPT_NAME_CODE_SEQUENCE)[0];
        assert_eq!(str_of(name, tags::CODE_VALUE).unwrap(), "113012");
        assert_eq!(
            str_of(description, tags::TEXT_VALUE).unwrap(),
            "Sphères du fantôme"
        );
        assert_eq!(
            str_of(description, tags::RELATIONSHIP_TYPE).unwrap(),
            "CONTAINS"
        );
    }

    #[test]
    fn no_sr_flags_in_a_kos() {
        let obj = open(&written());
        for tag in [
            tags::COMPLETION_FLAG,
            tags::VERIFICATION_FLAG,
            tags::VERIFYING_OBSERVER_SEQUENCE,
            tags::PERFORMED_PROCEDURE_CODE_SEQUENCE,
            tags::PREDECESSOR_DOCUMENTS_SEQUENCE,
        ] {
            assert!(obj.element(tag).is_err(), "{tag} in a KOS");
        }
    }

    #[test]
    fn performed_procedure_step_sequence_is_present_and_empty() {
        let obj = open(&written());
        let pps = obj
            .element(tags::REFERENCED_PERFORMED_PROCEDURE_STEP_SEQUENCE)
            .expect("type 2: present");
        assert_eq!(pps.items().map(<[_]>::len), Some(0));
    }

    #[test]
    fn images_have_no_concept_name() {
        let obj = open(&written());
        let images: Vec<_> = items(&obj, tags::CONTENT_SEQUENCE)
            .iter()
            .filter(|i| str_of(i, tags::VALUE_TYPE).as_deref() == Some("IMAGE"))
            .collect();
        assert_eq!(images.len(), 3);
        for image in &images {
            assert!(image.element(tags::CONCEPT_NAME_CODE_SEQUENCE).is_err());
            assert_eq!(str_of(image, tags::RELATIONSHIP_TYPE).unwrap(), "CONTAINS");
        }
        // Frame of the multi-frame image, presentation state nested in the
        // image's reference (Image Reference Macro).
        let dose = &items(images[1], tags::REFERENCED_SOP_SEQUENCE)[0];
        assert_eq!(str_of(dose, tags::REFERENCED_FRAME_NUMBER).unwrap(), "7");
        assert!(items(dose, tags::REFERENCED_SOP_SEQUENCE).is_empty());
        let with_pr = &items(images[2], tags::REFERENCED_SOP_SEQUENCE)[0];
        assert!(with_pr.element(tags::REFERENCED_FRAME_NUMBER).is_err());
        let pr = &items(with_pr, tags::REFERENCED_SOP_SEQUENCE)[0];
        assert_eq!(str_of(pr, tags::REFERENCED_SOP_CLASS_UID).unwrap(), GSPS);
        assert_eq!(
            str_of(pr, tags::REFERENCED_SOP_INSTANCE_UID).unwrap(),
            "1.2.3.8.1"
        );
    }

    #[test]
    fn evidence_lists_every_image_and_presentation() {
        // An image listed twice (two frames) is one instance of the evidence.
        let mut images = three_images();
        images.push(KeyImageRef {
            frames: vec![9],
            ..images[1].clone()
        });
        let bytes = encode(&KeyObjectTitle::OfInterest, &images, &KosOptions::default());
        let obj = open(&bytes);
        let mut listed = Vec::new();
        for study in items(&obj, tags::CURRENT_REQUESTED_PROCEDURE_EVIDENCE_SEQUENCE) {
            for series in items(study, tags::REFERENCED_SERIES_SEQUENCE) {
                for sop in items(series, tags::REFERENCED_SOP_SEQUENCE) {
                    listed.push(Evidence {
                        study_uid: str_of(study, tags::STUDY_INSTANCE_UID).unwrap(),
                        series_uid: str_of(series, tags::SERIES_INSTANCE_UID).unwrap(),
                        sop_class_uid: str_of(sop, tags::REFERENCED_SOP_CLASS_UID).unwrap(),
                        sop_instance_uid: str_of(sop, tags::REFERENCED_SOP_INSTANCE_UID).unwrap(),
                    });
                }
            }
        }
        listed.sort();
        let mut expected = vec![
            instance(SERIES, CT, "1.2.3.4.10"),
            instance(SERIES, CT, "1.2.3.4.32"),
            instance("1.2.3.7", RTDOSE, "1.2.3.7.1"),
            instance("1.2.3.8", GSPS, "1.2.3.8.1"),
        ];
        expected.sort();
        assert_eq!(listed, expected);
        assert!(
            obj.element(tags::PERTINENT_OTHER_EVIDENCE_SEQUENCE)
                .is_err()
        );
        assert_eq!(decode_kos(&bytes).unwrap().evidence.len(), 4);
    }

    #[test]
    fn one_title_per_document() {
        let obj = open(&written());
        assert_eq!(items(&obj, tags::CONCEPT_NAME_CODE_SEQUENCE).len(), 1);
        // No item under the root names (or is) another title of CID 7010,
        // nor nests a container.
        for item in items(&obj, tags::CONTENT_SEQUENCE) {
            assert_ne!(str_of(item, tags::VALUE_TYPE).as_deref(), Some("CONTAINER"));
            if let Some(name) = items(item, tags::CONCEPT_NAME_CODE_SEQUENCE).first() {
                let value = str_of(name, tags::CODE_VALUE).unwrap();
                assert_eq!(KeyObjectTitle::from_code_value(&value), None, "{value}");
            }
            assert!(item.element(tags::CONTENT_SEQUENCE).is_err());
        }
    }

    #[test]
    fn documents_share_the_given_series() {
        let series_uid = generate_uid();
        let write = |title: &KeyObjectTitle, n: i32| {
            encode_kos(
                title,
                &[slice(n as u32)],
                "",
                &source(),
                &KosOptions {
                    series_uid: series_uid.clone(),
                    instance_number: n,
                    ..KosOptions::default()
                },
            )
            .unwrap()
        };
        let (a, b) = (
            write(&KeyObjectTitle::OfInterest, 1),
            write(&KeyObjectTitle::ForTeaching, 2),
        );
        assert_eq!(
            (a.series_uid.as_str(), b.series_uid.as_str()),
            (series_uid.as_str(), series_uid.as_str())
        );
        assert_ne!(a.sop_uid, b.sop_uid);
        let (a, b) = (
            decode_kos(&a.part10).unwrap(),
            decode_kos(&b.part10).unwrap(),
        );
        assert_eq!(
            (a.series_uid, a.instance_number),
            (series_uid.clone(), Some(1))
        );
        assert_eq!((b.series_uid, b.instance_number), (series_uid, Some(2)));
        assert_eq!(
            (a.title, b.title),
            (KeyObjectTitle::OfInterest, KeyObjectTitle::ForTeaching)
        );
        // Without a series: a new one each time.
        let new = |_| {
            encode_kos(
                &KeyObjectTitle::OfInterest,
                &[slice(1)],
                "",
                &source(),
                &KosOptions::default(),
            )
            .unwrap()
            .series_uid
        };
        assert_ne!(new(0), new(1));
    }

    #[test]
    fn empty_selection_is_refused() {
        assert_eq!(
            encode_kos(
                &KeyObjectTitle::OfInterest,
                &[],
                "x",
                &source(),
                &KosOptions::default()
            ),
            Err(SrError::NoKeyImage)
        );
    }

    #[test]
    fn malformed_selections_are_refused() {
        let other = KeyObjectTitle::Other(Code::new("KEY1", "99LOCAL", "Staff"));
        let refused = |title: &KeyObjectTitle, images: &[KeyImageRef]| {
            matches!(
                encode_kos(title, images, "", &source(), &KosOptions::default()),
                Err(SrError::Unsupported(_))
            )
        };
        assert!(refused(&other, &[slice(1)]), "title outside CID 7010");
        let mut no_series = slice(1);
        no_series.image.series_uid.clear();
        assert!(refused(&KeyObjectTitle::OfInterest, &[no_series]));
        let mut no_pr_class = slice(1);
        no_pr_class.presentation = Some(instance("1.2.3.8", " ", "1.2.3.8.1"));
        assert!(refused(&KeyObjectTitle::OfInterest, &[no_pr_class]));
        let frame_zero = KeyImageRef {
            frames: vec![0],
            ..slice(1)
        };
        assert!(refused(&KeyObjectTitle::OfInterest, &[frame_zero]));
        // A read-only CID 7010 title is written (a loaded rejection note is
        // saved again with the list).
        assert!(
            encode_kos(
                &KeyObjectTitle::RejectedForQualityReasons,
                &[slice(1)],
                "",
                &source(),
                &KosOptions::default()
            )
            .is_ok()
        );
    }

    #[test]
    fn too_many_references_are_refused() {
        let many: Vec<KeyImageRef> = (1..=MAX_KEY_IMAGES as u32 + 1).map(slice).collect();
        assert_eq!(
            encode_kos(
                &KeyObjectTitle::OfInterest,
                &many,
                "",
                &source(),
                &KosOptions::default()
            ),
            Err(SrError::TooManyKeyImages(MAX_KEY_IMAGES + 1))
        );
        // Read: a document written elsewhere with one image too many.
        let root = ContentItem::container(
            Relationship::Contains,
            KeyObjectTitle::OfInterest.code(),
            many.iter().map(|r| image_item(None, r)).collect(),
        );
        let bytes = custom(
            KOS_SOP_CLASS_UID,
            "KO",
            Some("2010"),
            &root,
            &[],
            Vec::new(),
        );
        assert_eq!(
            decode_kos(&bytes),
            Err(SrError::TooManyKeyImages(MAX_KEY_IMAGES + 1))
        );
        assert!(
            SrError::TooManyKeyImages(10_001)
                .to_string()
                .contains("10000")
        );
        // Exactly the limit is read.
        let root = ContentItem::container(
            Relationship::Contains,
            KeyObjectTitle::OfInterest.code(),
            many[..MAX_KEY_IMAGES]
                .iter()
                .map(|r| image_item(None, r))
                .collect(),
        );
        let bytes = custom(
            KOS_SOP_CLASS_UID,
            "KO",
            Some("2010"),
            &root,
            &[],
            Vec::new(),
        );
        assert_eq!(decode_kos(&bytes).unwrap().images.len(), MAX_KEY_IMAGES);
    }

    // --- Reading ------------------------------------------------------------

    /// The two documents of `tests/fixtures/kos/`, written by highdicom 0.29
    /// (see `EXPECTED.md` there): CONTINUOUS root, IMAGE items named SCT
    /// 260753009 « Source », patched for a frame, a presentation state and an
    /// image of another study.
    #[test]
    fn reads_the_highdicom_fixtures() {
        const ROOT: &str = "1.2.826.0.1.3680043.10.511.9";
        let (study, other_study) = (format!("{ROOT}.1"), format!("{ROOT}.5"));
        let fixture = |name: &str| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/kos")
                .join(name);
            decode_kos(&std::fs::read(&path).unwrap())
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        };
        let image = |study: &str, series: u32, class: &str, sop: &str| Evidence {
            study_uid: study.into(),
            series_uid: format!("{ROOT}.{series}"),
            sop_class_uid: class.into(),
            sop_instance_uid: format!("{ROOT}.{sop}"),
        };
        let plain = |image: Evidence| KeyImageRef {
            image,
            frames: Vec::new(),
            presentation: None,
        };

        let rejected = fixture("kos-rejected.dcm");
        assert_eq!(rejected.title, KeyObjectTitle::RejectedForQualityReasons);
        assert!(rejected.title.is_rejection());
        assert_eq!(rejected.title.meaning(), "Rejected for Quality Reasons");
        assert_eq!(rejected.description, None);
        assert_eq!(rejected.observer, None);
        assert_eq!(
            rejected.images,
            vec![
                plain(image(&study, 2, CT, "10.1")),
                plain(image(&study, 2, CT, "10.2")),
            ]
        );
        assert_eq!(rejected.unlisted(), 0);
        assert_eq!(rejected.sop_class_uid, KOS_SOP_CLASS_UID);
        assert_eq!(rejected.study_uid, study);
        assert_eq!(rejected.series_uid, format!("{ROOT}.7"));
        assert_eq!(rejected.sop_uid, format!("{ROOT}.20"));
        assert_eq!(rejected.series_number, Some(405));
        assert_eq!(rejected.series_description, "Images clés");
        assert_eq!(rejected.instance_number, Some(1));
        assert_eq!(rejected.content_date.as_deref(), Some("20261030"));
        assert_eq!(rejected.content_time.as_deref(), Some("120000"));
        assert_eq!(rejected.evidence.len(), 2);

        let interest = fixture("kos-of-interest.dcm");
        assert_eq!(interest.title, KeyObjectTitle::OfInterest);
        assert!(!interest.title.is_rejection());
        assert_eq!(interest.description.as_deref(), Some("Sphères du fantôme"));
        assert_eq!(interest.observer.as_deref(), Some("Martin^Jean"));
        assert_eq!(
            interest.images,
            vec![
                plain(image(&study, 2, CT, "10.3")),
                // Frame 3 of an Enhanced CT.
                KeyImageRef {
                    image: image(&study, 3, "1.2.840.10008.5.1.4.1.1.2.1", "11"),
                    frames: vec![3],
                    presentation: None,
                },
                // A slice shown with a presentation state.
                KeyImageRef {
                    image: image(&study, 2, CT, "10.1"),
                    frames: Vec::new(),
                    presentation: Some(image(&study, 4, GSPS, "12")),
                },
                // An image of another study (Current Requested Procedure Evidence).
                plain(image(&other_study, 6, "1.2.840.10008.5.1.4.1.1.4", "13")),
            ]
        );
        assert_eq!(interest.unlisted(), 0);
        assert_eq!(interest.series_uid, format!("{ROOT}.7"), "one series");
        assert_eq!(interest.sop_uid, format!("{ROOT}.21"));
        assert_eq!(interest.instance_number, Some(2));
        let mut evidence: Vec<String> = interest
            .evidence
            .iter()
            .map(|e| e.sop_instance_uid.replace(&format!("{ROOT}."), ""))
            .collect();
        evidence.sort();
        assert_eq!(evidence, ["10.1", "10.3", "11", "12", "13"]);
    }

    #[test]
    fn rejection_title_is_read_and_flagged() {
        let bytes = encode(
            &KeyObjectTitle::RejectedForQualityReasons,
            &[slice(3)],
            &KosOptions::default(),
        );
        let doc = decode_kos(&bytes).unwrap();
        assert_eq!(doc.title, KeyObjectTitle::RejectedForQualityReasons);
        assert!(doc.title.is_rejection());
        assert_eq!(doc.title.meaning(), "Rejected for Quality Reasons");
        assert_eq!(doc.images, vec![slice(3)], "its images are listed");
    }

    /// As highdicom 0.29 writes them: CONTINUOUS root, IMAGE items named
    /// SCT 260753009 « Source »; an image outside the evidence.
    #[test]
    fn named_image_items_are_accepted() {
        let outside = KeyImageRef {
            image: Evidence {
                study_uid: String::new(),
                series_uid: String::new(),
                sop_class_uid: CT.into(),
                sop_instance_uid: "9.8.7.6".into(),
            },
            frames: Vec::new(),
            presentation: None,
        };
        let mut root = ContentItem::container(
            Relationship::Contains,
            Code::new("113000", "DCM", "Of Interest"),
            vec![
                image_item(Some(codes::source()), &slice(5)),
                image_item(Some(codes::source()), &outside),
            ],
        );
        root.continuous = true;
        let bytes = custom(
            KOS_SOP_CLASS_UID,
            "KO",
            Some("2010"),
            &root,
            &[slice(5).image],
            Vec::new(),
        );
        let doc = decode_kos(&bytes).unwrap();
        assert_eq!(doc.title, KeyObjectTitle::OfInterest);
        assert_eq!(doc.images, vec![slice(5), outside]);
        assert_eq!(doc.series_number, Some(7));
    }

    #[test]
    fn composite_items_are_counted_not_listed() {
        let root = ContentItem::container(
            Relationship::Contains,
            KeyObjectTitle::ForConference.code(),
            vec![
                image_item(None, &slice(1)),
                ContentItem::new(
                    Relationship::Contains,
                    codes::source(),
                    ContentValue::Composite(CompositeRef {
                        sop_class_uid: "1.2.840.10008.5.1.4.1.1.88.34".into(),
                        sop_instance_uid: "1.2.3.9.1".into(),
                    }),
                ),
                ContentItem::new(
                    Relationship::Contains,
                    codes::comment(),
                    ContentValue::Text("pas une description".into()),
                ),
            ],
        );
        let bytes = custom(
            KOS_SOP_CLASS_UID,
            "KO",
            Some("2010"),
            &root,
            &[],
            Vec::new(),
        );
        let doc = decode_kos(&bytes).unwrap();
        assert_eq!(doc.images.len(), 1);
        assert_eq!(doc.images[0].image.series_uid, "", "not in the evidence");
        assert_eq!(doc.description, None);
        assert_eq!(
            (doc.others, doc.unlisted()),
            (1, 1),
            "the comment is no reference"
        );
    }

    #[test]
    fn manifest_images_are_counted_not_listed() {
        let many: Vec<KeyImageRef> = (1..=MAX_KEY_IMAGES as u32 + 5).map(slice).collect();
        let root = ContentItem::container(
            Relationship::Contains,
            KeyObjectTitle::Manifest.code(),
            std::iter::once(ContentItem::new(
                Relationship::Contains,
                codes::key_object_description(),
                ContentValue::Text("Manifest Visit 1 Matlab".into()),
            ))
            .chain(many.iter().map(|r| image_item(None, r)))
            .collect(),
        );
        let bytes = custom(
            KOS_SOP_CLASS_UID,
            "KO",
            Some("2010"),
            &root,
            &[],
            Vec::new(),
        );
        let doc = decode_kos(&bytes).unwrap();
        assert!(doc.title.is_manifest());
        assert!(doc.images.is_empty());
        assert_eq!(doc.manifest_images, MAX_KEY_IMAGES + 5);
        assert_eq!(doc.unlisted(), MAX_KEY_IMAGES + 5);
        assert_eq!(doc.description.as_deref(), Some("Manifest Visit 1 Matlab"));
    }

    #[test]
    fn sr_class_with_template_2010_is_read() {
        let root = ContentItem::container(
            Relationship::Contains,
            KeyObjectTitle::ForTeaching.code(),
            vec![image_item(None, &slice(2))],
        );
        let bytes = custom(
            uids::BASIC_TEXT_SR_STORAGE,
            "SR",
            Some("2010"),
            &root,
            &[slice(2).image],
            vec![crate::seg::encode::text(
                tags::COMPLETION_FLAG,
                dicom_core::VR::CS,
                "COMPLETE",
            )],
        );
        let doc = decode_kos(&bytes).unwrap();
        assert_eq!(doc.title, KeyObjectTitle::ForTeaching);
        assert_eq!(doc.images, vec![slice(2)]);
        assert_eq!(doc.sop_class_uid, uids::BASIC_TEXT_SR_STORAGE);
        // Without the template, an SR is not a KOS.
        let bytes = custom(
            uids::BASIC_TEXT_SR_STORAGE,
            "SR",
            None,
            &root,
            &[],
            Vec::new(),
        );
        assert!(matches!(decode_kos(&bytes), Err(SrError::Unsupported(_))));
        // The KOS class without a template still is.
        let bytes = custom(KOS_SOP_CLASS_UID, "KO", None, &root, &[], Vec::new());
        assert_eq!(decode_kos(&bytes).unwrap().images.len(), 1);
    }

    #[test]
    fn measurement_report_is_not_a_kos() {
        let image = ImageRef {
            sop_class_uid: CT.into(),
            sop_instance_uid: "1.2.3.4.5".into(),
            frames: Vec::new(),
            segment: None,
            presentation: None,
        };
        let root = measurement_report(Some("Martin^Jean"), &[image], Vec::new());
        let sr = encode_sr(&root, &source(), &[], &SrOptions::default()).unwrap();
        let err = decode_kos(&sr.part10).unwrap_err();
        assert!(err.to_string().contains("KOS"), "{err}");
        // And a KOS is not a structured report for decode_sr.
        assert!(matches!(
            crate::sr::decode_sr(&written()),
            Err(SrError::Unsupported(_))
        ));
        // A KOS whose root has no title is refused.
        let untitled = ContentItem {
            concept: None,
            ..ContentItem::container(
                Relationship::Contains,
                KeyObjectTitle::OfInterest.code(),
                vec![image_item(None, &slice(1))],
            )
        };
        let bytes = custom(
            KOS_SOP_CLASS_UID,
            "KO",
            Some("2010"),
            &untitled,
            &[],
            Vec::new(),
        );
        assert!(matches!(decode_kos(&bytes), Err(SrError::Unsupported(_))));
    }

    /// Deterministic mutations (no fuzzer in the workspace): every
    /// truncation, bytes flipped at a fixed step, on the KOS written here
    /// and on a highdicom-like one. Errors are fine, panics are not.
    #[test]
    fn decode_kos_never_panics() {
        let mut root = ContentItem::container(
            Relationship::Contains,
            KeyObjectTitle::Manifest.code(),
            vec![image_item(Some(codes::source()), &three_images()[2])],
        );
        root.continuous = true;
        let mut samples = vec![
            written(),
            custom(
                KOS_SOP_CLASS_UID,
                "KO",
                Some("2010"),
                &root,
                &[],
                Vec::new(),
            ),
        ];
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kos");
        if let Ok(entries) = std::fs::read_dir(fixtures) {
            for entry in entries.flatten() {
                if entry.path().extension().is_some_and(|e| e == "dcm") {
                    samples.push(std::fs::read(entry.path()).unwrap());
                }
            }
        }
        let mut decoded = 0;
        for bytes in &samples {
            // Every truncation, with and without the preamble.
            for len in 0..bytes.len() {
                let _ = decode_kos(&bytes[..len]);
                let _ = decode_kos(&bytes[128.min(len)..len]);
            }
            // Every byte flipped, and two other flips one byte in three.
            for at in 0..bytes.len() {
                for flip in [0xff_u8, 0x80, 0x01] {
                    if flip != 0xff && at % 3 != 0 {
                        continue;
                    }
                    let mut mutated = bytes.clone();
                    mutated[at] ^= flip;
                    if decode_kos(&mutated).is_ok() {
                        decoded += 1;
                    }
                }
            }
        }
        assert!(decoded > 0, "some mutations still read");
    }
}
