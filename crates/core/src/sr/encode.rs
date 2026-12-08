//! Comprehensive 3D SR encoder (PS3.3 A.35.13).

use std::collections::BTreeMap;

use dicom_core::value::PrimitiveValue;
use dicom_core::{DataElement, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::InMemDicomObject;

use super::{ContentItem, ContentValue, ImageRef, Verifier};
use crate::seg::encode::{
    Element, code_item, format_ds, item, lo, sequence, shorts, single_value, text,
};
use crate::study::InstanceMeta;
use crate::uid::generate_uid;

/// Why a report cannot be encoded or decoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SrError {
    #[error("aucune mesure à enregistrer")]
    Empty,
    #[error("aucune image clé à enregistrer")]
    NoKeyImage,
    #[error("trop d'images clés dans un document : {0}, {max} au plus", max = crate::kos::MAX_KEY_IMAGES)]
    TooManyKeyImages(usize),
    #[error("rapport non pris en charge : {0}")]
    Unsupported(String),
    #[error("DICOM : {0}")]
    Dicom(String),
    /// The configured UID root was refused (see `crate::uid`).
    #[error("{0}")]
    Uid(#[from] crate::uid::UidRootError),
}

/// Descriptive attributes of the report.
#[derive(Debug, Clone, PartialEq)]
pub struct SrOptions {
    pub series_description: String,
    pub series_number: i32,
    /// `YYYYMMDD` / `HHMMSS`; empty means the source study date and time.
    pub content_date: String,
    pub content_time: String,
    pub institution: Option<String>,
    /// Template of the root container (e.g. `1500`).
    pub template: Option<String>,
    /// Completion Flag: `COMPLETE`, else `PARTIAL` (a draft).
    pub completed: bool,
    /// Who verified the content: Verification Flag `VERIFIED` and the
    /// Verifying Observer Sequence; `None`: `UNVERIFIED`.
    pub verifier: Option<Verifier>,
}

impl Default for SrOptions {
    fn default() -> Self {
        SrOptions {
            series_description: "Mesures".into(),
            series_number: 400,
            content_date: String::new(),
            content_time: String::new(),
            institution: None,
            template: Some("1500".into()),
            completed: true,
            verifier: None,
        }
    }
}

/// An instance referenced by the report: study, series, SOP class and instance.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Evidence {
    pub study_uid: String,
    pub series_uid: String,
    pub sop_class_uid: String,
    pub sop_instance_uid: String,
}

/// A Part 10 SR instance ready for STOW-RS.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedSr {
    pub part10: Vec<u8>,
    pub series_uid: String,
    pub sop_uid: String,
}

fn image_ref_item(r: &ImageRef) -> InMemDicomObject {
    let mut elements = vec![
        text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, &r.sop_class_uid),
        text(
            tags::REFERENCED_SOP_INSTANCE_UID,
            VR::UI,
            &r.sop_instance_uid,
        ),
    ];
    if !r.frames.is_empty() {
        let frames: Vec<String> = r.frames.iter().map(u32::to_string).collect();
        elements.push(text(
            tags::REFERENCED_FRAME_NUMBER,
            VR::IS,
            &frames.join("\\"),
        ));
    }
    if let Some(segment) = r.segment {
        elements.push(shorts(tags::REFERENCED_SEGMENT_NUMBER, &[segment]));
    }
    // Image Reference Macro (PS3.3 C.18.3.1.1): the presentation state to
    // apply, in a nested Referenced SOP Sequence.
    if let Some(pr) = &r.presentation {
        elements.push(sequence(
            tags::REFERENCED_SOP_SEQUENCE,
            vec![item([
                text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, &pr.sop_class_uid),
                text(
                    tags::REFERENCED_SOP_INSTANCE_UID,
                    VR::UI,
                    &pr.sop_instance_uid,
                ),
            ])],
        ));
    }
    item(elements)
}

/// Value attributes of a content item (without relationship and concept).
fn value_elements(value: &ContentValue, continuous: bool) -> Result<Vec<Element>, SrError> {
    Ok(match value {
        ContentValue::Container => vec![text(
            tags::CONTINUITY_OF_CONTENT,
            VR::CS,
            if continuous { "CONTINUOUS" } else { "SEPARATE" },
        )],
        ContentValue::Text(t) => vec![text(tags::TEXT_VALUE, VR::UT, t)],
        ContentValue::Code(c) => vec![sequence(tags::CONCEPT_CODE_SEQUENCE, vec![code_item(c)])],
        ContentValue::Num(v, unit) => vec![sequence(
            tags::MEASURED_VALUE_SEQUENCE,
            vec![item([
                text(tags::NUMERIC_VALUE, VR::DS, &format_ds(*v)),
                sequence(tags::MEASUREMENT_UNITS_CODE_SEQUENCE, vec![code_item(unit)]),
            ])],
        )],
        ContentValue::UidRef(uid) => vec![text(tags::UID, VR::UI, uid)],
        ContentValue::PersonName(name) => {
            vec![text(tags::PERSON_NAME, VR::PN, &single_value(name, 64))]
        }
        ContentValue::Image(r) => vec![sequence(
            tags::REFERENCED_SOP_SEQUENCE,
            vec![image_ref_item(r)],
        )],
        ContentValue::Composite(r) => vec![sequence(
            tags::REFERENCED_SOP_SEQUENCE,
            vec![item([
                text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, &r.sop_class_uid),
                text(
                    tags::REFERENCED_SOP_INSTANCE_UID,
                    VR::UI,
                    &r.sop_instance_uid,
                ),
            ])],
        )],
        ContentValue::Scoord {
            graphic_type,
            points,
        } => vec![
            DataElement::new(
                tags::GRAPHIC_DATA,
                VR::FL,
                PrimitiveValue::F32(
                    points
                        .iter()
                        .flat_map(|&(c, r)| [c as f32, r as f32])
                        .collect(),
                ),
            ),
            text(tags::GRAPHIC_TYPE, VR::CS, graphic_type),
        ],
        ContentValue::Date(v) => vec![text(tags::DATE, VR::DA, v)],
        ContentValue::Time(v) => vec![text(tags::TIME, VR::TM, v)],
        ContentValue::DateTime(v) => vec![text(tags::DATE_TIME, VR::DT, v)],
        ContentValue::NumQualified {
            value,
            unit,
            qualifier,
        } => vec![
            sequence(
                tags::MEASURED_VALUE_SEQUENCE,
                vec![item([
                    text(tags::NUMERIC_VALUE, VR::DS, &format_ds(*value)),
                    sequence(tags::MEASUREMENT_UNITS_CODE_SEQUENCE, vec![code_item(unit)]),
                ])],
            ),
            sequence(
                tags::NUMERIC_VALUE_QUALIFIER_CODE_SEQUENCE,
                vec![code_item(qualifier)],
            ),
        ],
        ContentValue::NumMissing { qualifier } => {
            let mut elements = vec![sequence(tags::MEASURED_VALUE_SEQUENCE, Vec::new())];
            if let Some(q) = qualifier {
                elements.push(sequence(
                    tags::NUMERIC_VALUE_QUALIFIER_CODE_SEQUENCE,
                    vec![code_item(q)],
                ));
            }
            elements
        }
        ContentValue::Scoord3d {
            graphic_type,
            points,
            frame_of_reference_uid,
        } => vec![
            DataElement::new(
                tags::GRAPHIC_DATA,
                VR::FL,
                PrimitiveValue::F32(
                    points
                        .iter()
                        .flat_map(|p| [p.x as f32, p.y as f32, p.z as f32])
                        .collect(),
                ),
            ),
            text(tags::GRAPHIC_TYPE, VR::CS, graphic_type),
            text(
                tags::REFERENCED_FRAME_OF_REFERENCE_UID,
                VR::UI,
                frame_of_reference_uid,
            ),
        ],
        ContentValue::Reference(path) => vec![DataElement::new(
            tags::REFERENCED_CONTENT_ITEM_IDENTIFIER,
            VR::UL,
            PrimitiveValue::U32(path.iter().copied().collect()),
        )],
        ContentValue::Other(t) => {
            return Err(SrError::Unsupported(format!("type de valeur {t}")));
        }
    })
}

/// Document-level or nested encoding of an item and its children.
fn content_elements(node: &ContentItem, root: bool) -> Result<Vec<Element>, SrError> {
    let mut elements = Vec::new();
    if !root {
        elements.push(text(
            tags::RELATIONSHIP_TYPE,
            VR::CS,
            node.relationship.as_dicom(),
        ));
    }
    if !matches!(node.value, ContentValue::Reference(_)) {
        elements.push(text(tags::VALUE_TYPE, VR::CS, node.value.value_type()));
    }
    if let Some(concept) = &node.concept {
        elements.push(sequence(
            tags::CONCEPT_NAME_CODE_SEQUENCE,
            vec![code_item(concept)],
        ));
    }
    elements.extend(value_elements(&node.value, node.continuous)?);
    if !node.children.is_empty() {
        elements.push(sequence(
            tags::CONTENT_SEQUENCE,
            node.children
                .iter()
                .map(|c| content_elements(c, false).map(item))
                .collect::<Result<_, _>>()?,
        ));
    }
    Ok(elements)
}

/// Content Date and Time of a document: `date` / `time`, else (empty) the
/// study date and time of `source`.
pub(crate) fn content_date_time(source: &InstanceMeta, date: &str, time: &str) -> (String, String) {
    let src = |tag| source.raw.str(tag).unwrap_or_default();
    let date = if date.is_empty() {
        src(tags::STUDY_DATE)
    } else {
        date.to_owned()
    };
    let time = if time.is_empty() {
        src(tags::STUDY_TIME)
    } else {
        time.to_owned()
    };
    (date, time)
}

/// What the header of a document written in the study of a source image
/// says of itself (its patient and study attributes are copied from that
/// image).
pub(crate) struct DocumentHeader<'a> {
    pub sop_class_uid: &'a str,
    pub modality: &'a str,
    pub series_uid: &'a str,
    pub sop_uid: &'a str,
    pub series_number: i32,
    pub series_description: &'a str,
    pub instance_number: i32,
    /// Already resolved (see [`content_date_time`]).
    pub content_date: &'a str,
    pub content_time: &'a str,
    pub institution: Option<&'a str>,
}

/// SOP Common, Patient, General Study, document series, General Equipment
/// and the instance number, content date and time of a document (SR or
/// KOS) in the study of `source`, whose patient and study attributes are
/// copied. The series module's Referenced Performed Procedure Step Sequence
/// is written empty (type 2).
pub(crate) fn document_header(source: &InstanceMeta, header: &DocumentHeader) -> Vec<Element> {
    let src = |tag| source.raw.str(tag).unwrap_or_default();
    let mut elements = vec![
        text(tags::SPECIFIC_CHARACTER_SET, VR::CS, "ISO_IR 192"),
        text(tags::SOP_CLASS_UID, VR::UI, header.sop_class_uid),
        text(tags::SOP_INSTANCE_UID, VR::UI, header.sop_uid),
        text(tags::STUDY_DATE, VR::DA, &src(tags::STUDY_DATE)),
        text(tags::SERIES_DATE, VR::DA, header.content_date),
        text(tags::CONTENT_DATE, VR::DA, header.content_date),
        text(tags::STUDY_TIME, VR::TM, &src(tags::STUDY_TIME)),
        text(tags::SERIES_TIME, VR::TM, header.content_time),
        text(tags::CONTENT_TIME, VR::TM, header.content_time),
        text(tags::ACCESSION_NUMBER, VR::SH, &src(tags::ACCESSION_NUMBER)),
        text(tags::MODALITY, VR::CS, header.modality),
        text(tags::MANUFACTURER, VR::LO, "OxideViewer"),
        text(
            tags::REFERRING_PHYSICIAN_NAME,
            VR::PN,
            &src(tags::REFERRING_PHYSICIAN_NAME),
        ),
        text(
            tags::STUDY_DESCRIPTION,
            VR::LO,
            &src(tags::STUDY_DESCRIPTION),
        ),
        lo(tags::SERIES_DESCRIPTION, header.series_description),
        sequence(
            tags::REFERENCED_PERFORMED_PROCEDURE_STEP_SEQUENCE,
            Vec::new(),
        ),
        text(tags::PATIENT_NAME, VR::PN, &src(tags::PATIENT_NAME)),
        text(tags::PATIENT_ID, VR::LO, &src(tags::PATIENT_ID)),
        text(
            tags::PATIENT_BIRTH_DATE,
            VR::DA,
            &src(tags::PATIENT_BIRTH_DATE),
        ),
        text(tags::PATIENT_SEX, VR::CS, &src(tags::PATIENT_SEX)),
        text(tags::SOFTWARE_VERSIONS, VR::LO, env!("CARGO_PKG_VERSION")),
        text(tags::STUDY_INSTANCE_UID, VR::UI, &source.study_uid),
        text(tags::SERIES_INSTANCE_UID, VR::UI, header.series_uid),
        text(tags::STUDY_ID, VR::SH, &src(tags::STUDY_ID)),
        text(
            tags::SERIES_NUMBER,
            VR::IS,
            &header.series_number.to_string(),
        ),
        text(
            tags::INSTANCE_NUMBER,
            VR::IS,
            &header.instance_number.to_string(),
        ),
    ];
    if let Some(institution) = header.institution.filter(|i| !i.is_empty()) {
        elements.push(lo(tags::INSTITUTION_NAME, institution));
    }
    elements
}

/// Current Requested Procedure Evidence Sequence of `evidence`: study →
/// series → instances, each level sorted by UID.
pub(crate) fn evidence_sequence(evidence: &[Evidence]) -> Element {
    references_sequence(
        tags::CURRENT_REQUESTED_PROCEDURE_EVIDENCE_SEQUENCE,
        evidence.iter(),
    )
}

/// The evidence sequences of an SR document of study `study_uid` (PS3.3
/// C.17.2, as highdicom writes them): the instances of its own study in
/// the Current Requested Procedure Evidence Sequence, always written;
/// those of other studies (a PET of another study fused on the measured
/// CT, BF-06) in the Pertinent Other Evidence Sequence, only when there
/// are some. Without a study UID, everything is current evidence.
pub(crate) fn evidence_sequences(evidence: &[Evidence], study_uid: &str) -> Vec<Element> {
    let own = |e: &&Evidence| study_uid.trim().is_empty() || e.study_uid == study_uid;
    let mut elements = vec![references_sequence(
        tags::CURRENT_REQUESTED_PROCEDURE_EVIDENCE_SEQUENCE,
        evidence.iter().filter(own),
    )];
    if evidence.iter().any(|e| !own(&e)) {
        elements.push(references_sequence(
            tags::PERTINENT_OTHER_EVIDENCE_SEQUENCE,
            evidence.iter().filter(|e| !own(e)),
        ));
    }
    elements
}

/// Sequence `tag` of `evidence` (Hierarchical SOP Instance Reference
/// Macro): study → series → instances, each level sorted by UID.
fn references_sequence<'a>(
    tag: dicom_core::Tag,
    evidence: impl Iterator<Item = &'a Evidence>,
) -> Element {
    let mut by_study: BTreeMap<&str, BTreeMap<&str, Vec<&Evidence>>> = BTreeMap::new();
    for e in evidence {
        by_study
            .entry(&e.study_uid)
            .or_default()
            .entry(&e.series_uid)
            .or_default()
            .push(e);
    }
    let evidence_items: Vec<InMemDicomObject> = by_study
        .into_iter()
        .map(|(study, series)| {
            item([
                sequence(
                    tags::REFERENCED_SERIES_SEQUENCE,
                    series
                        .into_iter()
                        .map(|(series_uid, instances)| {
                            item([
                                sequence(
                                    tags::REFERENCED_SOP_SEQUENCE,
                                    instances
                                        .into_iter()
                                        .map(|e| {
                                            item([
                                                text(
                                                    tags::REFERENCED_SOP_CLASS_UID,
                                                    VR::UI,
                                                    &e.sop_class_uid,
                                                ),
                                                text(
                                                    tags::REFERENCED_SOP_INSTANCE_UID,
                                                    VR::UI,
                                                    &e.sop_instance_uid,
                                                ),
                                            ])
                                        })
                                        .collect(),
                                ),
                                text(tags::SERIES_INSTANCE_UID, VR::UI, series_uid),
                            ])
                        })
                        .collect(),
                ),
                text(tags::STUDY_INSTANCE_UID, VR::UI, study),
            ])
        })
        .collect();
    sequence(tag, evidence_items)
}

/// Content Template Sequence naming DCMR template `template`.
pub(crate) fn content_template(template: &str) -> Element {
    sequence(
        tags::CONTENT_TEMPLATE_SEQUENCE,
        vec![item([
            text(tags::MAPPING_RESOURCE, VR::CS, "DCMR"),
            text(tags::TEMPLATE_IDENTIFIER, VR::CS, template),
        ])],
    )
}

/// The document-level content of `root`, which must be a CONTAINER: its
/// value type, concept name, continuity and content sequence.
pub(crate) fn root_content(root: &ContentItem) -> Result<Vec<Element>, SrError> {
    if root.value != ContentValue::Container {
        return Err(SrError::Unsupported(
            "la racine doit être un CONTAINER".into(),
        ));
    }
    content_elements(root, true)
}

/// A Part 10 file (Explicit VR Little Endian) of the dataset `elements`.
pub(crate) fn write_part10(elements: Vec<Element>) -> Result<Vec<u8>, SrError> {
    let obj = InMemDicomObject::from_element_iter(elements);
    let file = obj
        .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
        .map_err(|e| SrError::Dicom(e.to_string()))?;
    let mut part10 = Vec::new();
    file.write_all(&mut part10)
        .map_err(|e| SrError::Dicom(e.to_string()))?;
    Ok(part10)
}

/// Encodes `root` (a CONTAINER) as a Comprehensive 3D SR in a new series of
/// the study of `source`, whose patient and study attributes are copied.
/// `evidence` lists every instance the report references.
pub fn encode_sr(
    root: &ContentItem,
    source: &InstanceMeta,
    evidence: &[Evidence],
    options: &SrOptions,
) -> Result<EncodedSr, SrError> {
    crate::uid::check_uid_root()?;
    let content = root_content(root)?;
    let (content_date, content_time) =
        content_date_time(source, &options.content_date, &options.content_time);
    let series_uid = generate_uid();
    let sop_uid = generate_uid();
    let mut elements = document_header(
        source,
        &DocumentHeader {
            sop_class_uid: uids::COMPREHENSIVE3_DSR_STORAGE,
            modality: "SR",
            series_uid: &series_uid,
            sop_uid: &sop_uid,
            series_number: options.series_number,
            series_description: &options.series_description,
            instance_number: 1,
            content_date: &content_date,
            content_time: &content_time,
            institution: options.institution.as_deref(),
        },
    );
    // SR Document General module.
    elements.extend([
        text(
            tags::COMPLETION_FLAG,
            VR::CS,
            if options.completed {
                "COMPLETE"
            } else {
                "PARTIAL"
            },
        ),
        text(
            tags::VERIFICATION_FLAG,
            VR::CS,
            if options.verifier.is_some() {
                "VERIFIED"
            } else {
                "UNVERIFIED"
            },
        ),
    ]);
    elements.extend(evidence_sequences(evidence, &source.study_uid));
    elements.push(sequence(
        tags::PERFORMED_PROCEDURE_CODE_SEQUENCE,
        Vec::new(),
    ));
    if let Some(verifier) = &options.verifier {
        elements.push(sequence(
            tags::VERIFYING_OBSERVER_SEQUENCE,
            vec![item([
                text(
                    tags::VERIFYING_OBSERVER_NAME,
                    VR::PN,
                    &crate::person::dicom_person_name(&verifier.name)
                        .unwrap_or_else(|| "UNKNOWN".into()),
                ),
                sequence(
                    tags::VERIFYING_OBSERVER_IDENTIFICATION_CODE_SEQUENCE,
                    Vec::new(),
                ),
                lo(
                    tags::VERIFYING_ORGANIZATION,
                    verifier.organization.as_deref().unwrap_or_default(),
                ),
                text(
                    tags::VERIFICATION_DATE_TIME,
                    VR::DT,
                    verifier.datetime.as_deref().unwrap_or_default(),
                ),
            ])],
        ));
    }
    if let Some(template) = &options.template {
        elements.push(content_template(template));
    }
    elements.extend(content);
    Ok(EncodedSr {
        part10: write_part10(elements)?,
        series_uid,
        sop_uid,
    })
}
