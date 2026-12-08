//! SR decoder: the content tree and the evidence of any SR document.

use dicom_core::Tag;
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;

use super::encode::{Evidence, SrError};
use super::{CompositeRef, ContentItem, ContentValue, ImageRef, Relationship};
use crate::geometry::Vec3;
use crate::seg::Code;

/// One verifying observer of a report.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Verifier {
    pub name: String,
    pub organization: Option<String>,
    pub datetime: Option<String>,
}

/// Document-level attributes of a report.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SrHeaderInfo {
    pub sop_class_uid: String,
    pub instance_number: Option<i32>,
    /// `CompletionFlag == COMPLETE`; `None` if absent.
    pub completed: Option<bool>,
    /// `VerificationFlag == VERIFIED`; `None` if absent.
    pub verified: Option<bool>,
    pub verifiers: Vec<Verifier>,
    pub content_date: Option<String>,
    pub content_time: Option<String>,
    pub institution: Option<String>,
}

/// A decoded report.
#[derive(Debug, Clone, PartialEq)]
pub struct SrDocument {
    pub study_uid: String,
    pub series_uid: String,
    pub sop_instance_uid: String,
    pub series_description: String,
    /// Template identifier of the root, e.g. `1500`.
    pub template: Option<String>,
    pub root: ContentItem,
    pub header: SrHeaderInfo,
    /// Instances listed in the evidence sequences.
    pub evidence: Vec<Evidence>,
}

impl SrDocument {
    /// Series holding instance `sop_uid`, according to the evidence.
    pub fn series_of(&self, sop_uid: &str) -> Option<&str> {
        self.evidence
            .iter()
            .find(|e| e.sop_instance_uid == sop_uid)
            .map(|e| e.series_uid.as_str())
    }
}

pub(crate) fn text(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let value = obj.element(tag).ok()?.to_str().ok()?;
    Some(value.trim_end_matches(['\0', ' ']).to_string())
}

fn items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
    obj.element(tag).ok().and_then(|e| e.items()).unwrap_or(&[])
}

fn code(obj: &InMemDicomObject, tag: Tag) -> Option<Code> {
    items(obj, tag).first().map(|c| Code {
        value: text(c, tags::CODE_VALUE)
            .or_else(|| text(c, tags::LONG_CODE_VALUE))
            .or_else(|| text(c, tags::URN_CODE_VALUE))
            .unwrap_or_default(),
        scheme: text(c, tags::CODING_SCHEME_DESIGNATOR).unwrap_or_default(),
        meaning: text(c, tags::CODE_MEANING).unwrap_or_default(),
    })
}

fn image_ref(obj: &InMemDicomObject) -> Option<ImageRef> {
    let r = items(obj, tags::REFERENCED_SOP_SEQUENCE).first()?;
    Some(ImageRef {
        sop_class_uid: text(r, tags::REFERENCED_SOP_CLASS_UID).unwrap_or_default(),
        sop_instance_uid: text(r, tags::REFERENCED_SOP_INSTANCE_UID)?,
        frames: r
            .element(tags::REFERENCED_FRAME_NUMBER)
            .ok()
            .and_then(|e| e.to_multi_int::<u32>().ok())
            .unwrap_or_default(),
        segment: r
            .element(tags::REFERENCED_SEGMENT_NUMBER)
            .ok()
            .and_then(|e| e.to_int::<u16>().ok()),
        presentation: items(r, tags::REFERENCED_SOP_SEQUENCE)
            .first()
            .and_then(|pr| {
                Some(CompositeRef {
                    sop_class_uid: text(pr, tags::REFERENCED_SOP_CLASS_UID).unwrap_or_default(),
                    sop_instance_uid: text(pr, tags::REFERENCED_SOP_INSTANCE_UID)
                        .filter(|uid| !uid.is_empty())?,
                })
            }),
    })
}

/// One content item; value types this model does not interpret are kept as
/// `ContentValue::Other` so that their children are still read.
fn content(obj: &InMemDicomObject) -> ContentItem {
    let relationship = text(obj, tags::RELATIONSHIP_TYPE)
        .and_then(|r| Relationship::parse(&r))
        .unwrap_or(Relationship::Contains);
    let concept = code(obj, tags::CONCEPT_NAME_CODE_SEQUENCE);
    let value = match text(obj, tags::VALUE_TYPE).unwrap_or_default().as_str() {
        "CONTAINER" => ContentValue::Container,
        "TEXT" => ContentValue::Text(text(obj, tags::TEXT_VALUE).unwrap_or_default()),
        "CODE" => code(obj, tags::CONCEPT_CODE_SEQUENCE)
            .map_or(ContentValue::Container, ContentValue::Code),
        "NUM" => {
            let qualifier = code(obj, tags::NUMERIC_VALUE_QUALIFIER_CODE_SEQUENCE);
            // A value without its (Type 1) units is still shown, unitless.
            let measured = items(obj, tags::MEASURED_VALUE_SEQUENCE)
                .first()
                .and_then(|m| {
                    let value = m.element(tags::NUMERIC_VALUE).ok()?.to_float64().ok()?;
                    let unit = code(m, tags::MEASUREMENT_UNITS_CODE_SEQUENCE)
                        .unwrap_or_else(|| Code::new("", "", ""));
                    Some((value, unit))
                });
            match (measured, qualifier) {
                (Some((value, unit)), None) => ContentValue::Num(value, unit),
                (Some((value, unit)), Some(qualifier)) => ContentValue::NumQualified {
                    value,
                    unit,
                    qualifier,
                },
                (None, qualifier) => ContentValue::NumMissing { qualifier },
            }
        }
        "DATE" => ContentValue::Date(text(obj, tags::DATE).unwrap_or_default()),
        "TIME" => ContentValue::Time(text(obj, tags::TIME).unwrap_or_default()),
        "DATETIME" => ContentValue::DateTime(text(obj, tags::DATE_TIME).unwrap_or_default()),
        "SCOORD3D" => {
            let data = obj
                .element(tags::GRAPHIC_DATA)
                .ok()
                .and_then(|e| e.to_multi_float32().ok())
                .unwrap_or_default();
            ContentValue::Scoord3d {
                graphic_type: text(obj, tags::GRAPHIC_TYPE).unwrap_or_default(),
                points: data
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&[x, y, z]| Vec3::new(f64::from(x), f64::from(y), f64::from(z)))
                    .collect(),
                frame_of_reference_uid: text(obj, tags::REFERENCED_FRAME_OF_REFERENCE_UID)
                    .unwrap_or_default(),
            }
        }
        "UIDREF" => ContentValue::UidRef(text(obj, tags::UID).unwrap_or_default()),
        "PNAME" => ContentValue::PersonName(text(obj, tags::PERSON_NAME).unwrap_or_default()),
        "IMAGE" => image_ref(obj).map_or(ContentValue::Container, ContentValue::Image),
        "COMPOSITE" => image_ref(obj).map_or(ContentValue::Container, |r| {
            ContentValue::Composite(CompositeRef {
                sop_class_uid: r.sop_class_uid,
                sop_instance_uid: r.sop_instance_uid,
            })
        }),
        "SCOORD" => {
            let data = obj
                .element(tags::GRAPHIC_DATA)
                .ok()
                .and_then(|e| e.to_multi_float32().ok())
                .unwrap_or_default();
            ContentValue::Scoord {
                graphic_type: text(obj, tags::GRAPHIC_TYPE).unwrap_or_default(),
                points: data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[c, r]| (f64::from(c), f64::from(r)))
                    .collect(),
            }
        }
        "" => match obj.element(tags::REFERENCED_CONTENT_ITEM_IDENTIFIER) {
            Ok(e) => ContentValue::Reference(e.to_multi_int::<u32>().unwrap_or_default()),
            Err(_) => ContentValue::Container,
        },
        other => ContentValue::Other(other.to_string()),
    };
    ContentItem {
        relationship,
        concept,
        value,
        continuous: text(obj, tags::CONTINUITY_OF_CONTENT).as_deref() == Some("CONTINUOUS"),
        children: items(obj, tags::CONTENT_SEQUENCE)
            .iter()
            .map(content)
            .collect(),
    }
}

fn flag(obj: &InMemDicomObject, tag: Tag, yes: &str) -> Option<bool> {
    text(obj, tag).map(|v| v == yes)
}

fn header(obj: &InMemDicomObject) -> SrHeaderInfo {
    let non_empty = |tag| text(obj, tag).filter(|v| !v.is_empty());
    SrHeaderInfo {
        sop_class_uid: text(obj, tags::SOP_CLASS_UID).unwrap_or_default(),
        instance_number: obj
            .element(tags::INSTANCE_NUMBER)
            .ok()
            .and_then(|e| e.to_int::<i32>().ok()),
        completed: flag(obj, tags::COMPLETION_FLAG, "COMPLETE"),
        verified: flag(obj, tags::VERIFICATION_FLAG, "VERIFIED"),
        verifiers: items(obj, tags::VERIFYING_OBSERVER_SEQUENCE)
            .iter()
            .map(|v| Verifier {
                name: text(v, tags::VERIFYING_OBSERVER_NAME).unwrap_or_default(),
                organization: text(v, tags::VERIFYING_ORGANIZATION).filter(|s| !s.is_empty()),
                datetime: text(v, tags::VERIFICATION_DATE_TIME).filter(|s| !s.is_empty()),
            })
            .collect(),
        content_date: non_empty(tags::CONTENT_DATE),
        content_time: non_empty(tags::CONTENT_TIME),
        institution: non_empty(tags::INSTITUTION_NAME),
    }
}

/// The dataset of a Part 10 file (with or without preamble), after a check
/// of its sequence depth.
pub(crate) fn open_part10(part10: &[u8]) -> Result<InMemDicomObject, SrError> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_depth(body, crate::depth::MAX_SEQUENCE_DEPTH)
        .map_err(|e| SrError::Dicom(e.to_string()))?;
    let file = dicom_object::from_reader(body).map_err(|e| SrError::Dicom(e.to_string()))?;
    Ok(file.into_inner())
}

/// The document of an SR-like dataset (SR, KOS): identifiers, header,
/// evidence (current and pertinent other) and content tree.
pub(crate) fn read_document(obj: &InMemDicomObject) -> SrDocument {
    let mut evidence = Vec::new();
    for tag in [
        tags::CURRENT_REQUESTED_PROCEDURE_EVIDENCE_SEQUENCE,
        tags::PERTINENT_OTHER_EVIDENCE_SEQUENCE,
    ] {
        for study in items(obj, tag) {
            let study_uid = text(study, tags::STUDY_INSTANCE_UID).unwrap_or_default();
            for series in items(study, tags::REFERENCED_SERIES_SEQUENCE) {
                let series_uid = text(series, tags::SERIES_INSTANCE_UID).unwrap_or_default();
                for sop in items(series, tags::REFERENCED_SOP_SEQUENCE) {
                    evidence.push(Evidence {
                        study_uid: study_uid.clone(),
                        series_uid: series_uid.clone(),
                        sop_class_uid: text(sop, tags::REFERENCED_SOP_CLASS_UID)
                            .unwrap_or_default(),
                        sop_instance_uid: text(sop, tags::REFERENCED_SOP_INSTANCE_UID)
                            .unwrap_or_default(),
                    });
                }
            }
        }
    }
    SrDocument {
        study_uid: text(obj, tags::STUDY_INSTANCE_UID).unwrap_or_default(),
        series_uid: text(obj, tags::SERIES_INSTANCE_UID).unwrap_or_default(),
        sop_instance_uid: text(obj, tags::SOP_INSTANCE_UID).unwrap_or_default(),
        series_description: text(obj, tags::SERIES_DESCRIPTION).unwrap_or_default(),
        template: items(obj, tags::CONTENT_TEMPLATE_SEQUENCE)
            .first()
            .and_then(|t| text(t, tags::TEMPLATE_IDENTIFIER)),
        root: content(obj),
        header: header(obj),
        evidence,
    }
}

/// Decodes any SR instance (Part 10, with or without preamble).
pub fn decode_sr(part10: &[u8]) -> Result<SrDocument, SrError> {
    let obj = open_part10(part10)?;
    if text(&obj, tags::MODALITY).as_deref() != Some("SR") {
        return Err(SrError::Unsupported(
            "ce n'est pas un rapport structuré".into(),
        ));
    }
    Ok(read_document(&obj))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::sr::{SrOptions, codes, encode_sr};
    use crate::study::InstanceMeta;
    use dicom_core::value::DataSetSequence;
    use dicom_core::{DataElement, VR};
    use dicom_dictionary_std::uids;
    use serde_json::json;

    fn source() -> InstanceMeta {
        InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
                "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
                "00080018": {"vr": "UI", "Value": ["1.2.3.4.5"]},
                "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
                "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^Jane"}]},
                "00100020": {"vr": "LO", "Value": ["PID-1"]},
                "00080020": {"vr": "DA", "Value": ["20261030"]},
                "00080060": {"vr": "CS", "Value": ["CT"]}
            }))
            .unwrap(),
        )
        .unwrap()
    }

    fn s(tag: Tag, vr: VR, v: &str) -> DataElement<InMemDicomObject> {
        DataElement::new(tag, vr, dicom_core::value::PrimitiveValue::from(v))
    }

    fn seq(tag: Tag, items: Vec<InMemDicomObject>) -> DataElement<InMemDicomObject> {
        DataElement::new(tag, VR::SQ, DataSetSequence::from(items))
    }

    fn named(value: &str) -> DataElement<InMemDicomObject> {
        seq(
            tags::CONCEPT_NAME_CODE_SEQUENCE,
            vec![InMemDicomObject::from_element_iter([
                s(tags::CODE_VALUE, VR::SH, value),
                s(tags::CODING_SCHEME_DESIGNATOR, VR::SH, "DCM"),
                s(tags::CODE_MEANING, VR::LO, "Concept"),
            ])],
        )
    }

    /// Part 10 SR built by hand from the document-level `elements`.
    fn part10(elements: Vec<DataElement<InMemDicomObject>>) -> Vec<u8> {
        let mut all = vec![
            s(
                tags::SOP_CLASS_UID,
                VR::UI,
                uids::COMPREHENSIVE3_DSR_STORAGE,
            ),
            s(tags::SOP_INSTANCE_UID, VR::UI, "1.2.3.4.9"),
            s(tags::MODALITY, VR::CS, "SR"),
            s(tags::VALUE_TYPE, VR::CS, "CONTAINER"),
            s(tags::CONTINUITY_OF_CONTENT, VR::CS, "SEPARATE"),
        ];
        all.extend(elements);
        let file = InMemDicomObject::from_element_iter(all)
            .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
            .unwrap();
        let mut out = Vec::new();
        file.write_all(&mut out).unwrap();
        out
    }

    fn child(r: &str, vt: &str, extra: Vec<DataElement<InMemDicomObject>>) -> InMemDicomObject {
        let mut e = vec![s(tags::RELATIONSHIP_TYPE, VR::CS, r), named("1")];
        if !vt.is_empty() {
            e.push(s(tags::VALUE_TYPE, VR::CS, vt));
        }
        e.extend(extra);
        InMemDicomObject::from_element_iter(e)
    }

    #[test]
    fn new_value_types_survive_a_round_trip() {
        let c = |n: &str| codes::ucum(n, n);
        let mut root = ContentItem::container(
            Relationship::Contains,
            codes::measurement_report(),
            vec![
                ContentItem::new(
                    Relationship::Contains,
                    c("a"),
                    ContentValue::Date("20261102".into()),
                ),
                ContentItem::new(
                    Relationship::Contains,
                    c("b"),
                    ContentValue::Time("143200".into()),
                ),
                ContentItem::new(
                    Relationship::Contains,
                    c("c"),
                    ContentValue::DateTime("20261102143200".into()),
                ),
                ContentItem::new(
                    Relationship::Contains,
                    c("d"),
                    ContentValue::NumMissing {
                        qualifier: Some(Code::new("114006", "DCM", "Measurement failure")),
                    },
                ),
                ContentItem::new(
                    Relationship::Contains,
                    c("g"),
                    ContentValue::NumQualified {
                        value: 0.0042,
                        unit: codes::ucum("mm", "millimeter"),
                        qualifier: Code::new("114008", "DCM", "Value out of range"),
                    },
                ),
                ContentItem::new(
                    Relationship::Contains,
                    c("e"),
                    ContentValue::Scoord3d {
                        graphic_type: "POINT".into(),
                        points: vec![Vec3::new(1.0, 2.0, 3.0)],
                        frame_of_reference_uid: "1.2.3".into(),
                    },
                ),
                ContentItem::new(
                    Relationship::HasAcqContext,
                    c("f"),
                    ContentValue::Text("ctx".into()),
                ),
            ],
        );
        root.continuous = true;
        let encoded = encode_sr(&root, &source(), &[], &SrOptions::default()).unwrap();
        let back = decode_sr(&encoded.part10).unwrap();
        assert!(back.root.continuous);
        assert!(!back.root.children[0].continuous);
        assert_eq!(back.root.children.len(), root.children.len());
        for (a, b) in back.root.children.iter().zip(&root.children) {
            assert_eq!(a.value, b.value);
            assert_eq!(a.relationship, b.relationship);
        }
    }

    #[test]
    fn evidence_of_another_study_is_pertinent_other_evidence() {
        // BF-06: a PET of study 9.9 fused on the measured CT of study 1.2.3.
        let root = ContentItem::container(
            Relationship::Contains,
            codes::measurement_report(),
            Vec::new(),
        );
        let evidence = |study: &str, series: &str, sop: &str| crate::sr::Evidence {
            study_uid: study.into(),
            series_uid: series.into(),
            sop_class_uid: uids::CT_IMAGE_STORAGE.into(),
            sop_instance_uid: sop.into(),
        };
        let ct = evidence("1.2.3", "1.2.3.4", "1.2.3.4.5");
        let pet = evidence("9.9", "9.9.1", "9.9.1.1");
        let encoded = encode_sr(
            &root,
            &source(),
            &[ct.clone(), pet.clone()],
            &SrOptions::default(),
        )
        .unwrap();
        let obj = open_part10(&encoded.part10).unwrap();
        let studies = |tag: Tag| -> Vec<String> {
            items(&obj, tag)
                .iter()
                .filter_map(|s| text(s, tags::STUDY_INSTANCE_UID))
                .collect()
        };
        assert_eq!(
            studies(tags::CURRENT_REQUESTED_PROCEDURE_EVIDENCE_SEQUENCE),
            ["1.2.3"]
        );
        assert_eq!(studies(tags::PERTINENT_OTHER_EVIDENCE_SEQUENCE), ["9.9"]);
        // Read back from both.
        assert_eq!(
            decode_sr(&encoded.part10).unwrap().evidence,
            [ct.clone(), pet]
        );
        // One study: no Pertinent Other Evidence Sequence, as before.
        let alone = encode_sr(&root, &source(), &[ct], &SrOptions::default()).unwrap();
        let obj = open_part10(&alone.part10).unwrap();
        assert!(
            obj.element(tags::PERTINENT_OTHER_EVIDENCE_SEQUENCE)
                .is_err()
        );
    }

    #[test]
    fn completion_and_verification_flags_roundtrip() {
        let root = ContentItem::container(
            Relationship::Contains,
            codes::measurement_report(),
            vec![ContentItem::new(
                Relationship::Contains,
                codes::comment(),
                ContentValue::Text("x".into()),
            )],
        );
        let default = encode_sr(&root, &source(), &[], &SrOptions::default()).unwrap();
        let back = decode_sr(&default.part10).unwrap().header;
        assert_eq!((back.completed, back.verified), (Some(true), Some(false)));
        assert!(back.verifiers.is_empty());

        let draft = SrOptions {
            completed: false,
            ..SrOptions::default()
        };
        let back = decode_sr(&encode_sr(&root, &source(), &[], &draft).unwrap().part10)
            .unwrap()
            .header;
        assert_eq!((back.completed, back.verified), (Some(false), Some(false)));

        let verifier = Verifier {
            name: "Dupont^Jeanne".into(),
            organization: Some("CHU Exemple".into()),
            datetime: Some("20261103101500".into()),
        };
        let verified = SrOptions {
            verifier: Some(verifier.clone()),
            ..SrOptions::default()
        };
        let back = decode_sr(&encode_sr(&root, &source(), &[], &verified).unwrap().part10)
            .unwrap()
            .header;
        assert_eq!((back.completed, back.verified), (Some(true), Some(true)));
        assert_eq!(back.verifiers, vec![verifier]);
    }

    #[test]
    fn other_values_cannot_be_encoded() {
        let root = ContentItem::container(
            Relationship::Contains,
            codes::measurement_report(),
            vec![ContentItem::new(
                Relationship::Contains,
                codes::comment(),
                ContentValue::Other("WAVEFORM".into()),
            )],
        );
        assert!(matches!(
            encode_sr(&root, &source(), &[], &SrOptions::default()),
            Err(SrError::Unsupported(_))
        ));
    }

    #[test]
    fn unknown_value_type_is_kept_with_its_children() {
        let text_child = child("CONTAINS", "TEXT", vec![s(tags::TEXT_VALUE, VR::UT, "x")]);
        let wave = child(
            "CONTAINS",
            "WAVEFORM",
            vec![seq(tags::CONTENT_SEQUENCE, vec![text_child])],
        );
        let doc = decode_sr(&part10(vec![seq(tags::CONTENT_SEQUENCE, vec![wave])])).unwrap();
        let item = &doc.root.children[0];
        assert_eq!(item.value, ContentValue::Other("WAVEFORM".into()));
        assert_eq!(item.children[0].value, ContentValue::Text("x".into()));
    }

    fn measured(value: &str, unit: bool) -> DataElement<InMemDicomObject> {
        let mut elements = vec![s(tags::NUMERIC_VALUE, VR::DS, value)];
        if unit {
            elements.push(seq(
                tags::MEASUREMENT_UNITS_CODE_SEQUENCE,
                vec![InMemDicomObject::from_element_iter([
                    s(tags::CODE_VALUE, VR::SH, "mm"),
                    s(tags::CODING_SCHEME_DESIGNATOR, VR::SH, "UCUM"),
                    s(tags::CODE_MEANING, VR::LO, "millimeter"),
                ])],
            ));
        }
        seq(
            tags::MEASURED_VALUE_SEQUENCE,
            vec![InMemDicomObject::from_element_iter(elements)],
        )
    }

    #[test]
    fn num_with_a_qualifier_keeps_its_value() {
        let qualifier = seq(
            tags::NUMERIC_VALUE_QUALIFIER_CODE_SEQUENCE,
            vec![InMemDicomObject::from_element_iter([
                s(tags::CODE_VALUE, VR::SH, "114008"),
                s(tags::CODING_SCHEME_DESIGNATOR, VR::SH, "DCM"),
                s(tags::CODE_MEANING, VR::LO, "Value out of range"),
            ])],
        );
        let num = child("CONTAINS", "NUM", vec![measured("300", true), qualifier]);
        let doc = decode_sr(&part10(vec![seq(tags::CONTENT_SEQUENCE, vec![num])])).unwrap();
        assert_eq!(
            doc.root.children[0].value,
            ContentValue::NumQualified {
                value: 300.0,
                unit: Code::new("mm", "UCUM", "millimeter"),
                qualifier: Code::new("114008", "DCM", "Value out of range"),
            }
        );
    }

    #[test]
    fn num_without_units_keeps_its_value() {
        let num = child("CONTAINS", "NUM", vec![measured("4.5", false)]);
        let doc = decode_sr(&part10(vec![seq(tags::CONTENT_SEQUENCE, vec![num])])).unwrap();
        assert!(matches!(
            &doc.root.children[0].value,
            ContentValue::Num(v, unit) if *v == 4.5 && unit.value.is_empty()
        ));
    }

    #[test]
    fn by_reference_items_are_read() {
        let reference = InMemDicomObject::from_element_iter([
            s(tags::RELATIONSHIP_TYPE, VR::CS, "INFERRED FROM"),
            DataElement::new(
                tags::REFERENCED_CONTENT_ITEM_IDENTIFIER,
                VR::UL,
                dicom_core::value::PrimitiveValue::U32([1, 2, 3].into_iter().collect()),
            ),
        ]);
        let doc = decode_sr(&part10(vec![seq(tags::CONTENT_SEQUENCE, vec![reference])])).unwrap();
        let item = &doc.root.children[0];
        assert_eq!(item.value, ContentValue::Reference(vec![1, 2, 3]));
        assert_eq!(item.relationship, Relationship::InferredFrom);
        assert_eq!(item.concept, None);
    }

    #[test]
    fn header_is_read() {
        let verifier = InMemDicomObject::from_element_iter([
            s(tags::VERIFYING_OBSERVER_NAME, VR::PN, "Martin^Jean"),
            s(tags::VERIFYING_ORGANIZATION, VR::LO, "CHU Exemple"),
            s(tags::VERIFICATION_DATE_TIME, VR::DT, "20261102143200"),
        ]);
        let doc = decode_sr(&part10(vec![
            s(tags::COMPLETION_FLAG, VR::CS, "COMPLETE"),
            s(tags::VERIFICATION_FLAG, VR::CS, "VERIFIED"),
            seq(tags::VERIFYING_OBSERVER_SEQUENCE, vec![verifier]),
            s(tags::CONTENT_DATE, VR::DA, "20261102"),
            s(tags::CONTENT_TIME, VR::TM, "143200"),
            s(tags::INSTITUTION_NAME, VR::LO, "CHU Exemple"),
            s(tags::INSTANCE_NUMBER, VR::IS, "3"),
        ]))
        .unwrap();
        assert_eq!(
            doc.header,
            SrHeaderInfo {
                sop_class_uid: uids::COMPREHENSIVE3_DSR_STORAGE.into(),
                instance_number: Some(3),
                completed: Some(true),
                verified: Some(true),
                verifiers: vec![Verifier {
                    name: "Martin^Jean".into(),
                    organization: Some("CHU Exemple".into()),
                    datetime: Some("20261102143200".into()),
                }],
                content_date: Some("20261102".into()),
                content_time: Some("143200".into()),
                institution: Some("CHU Exemple".into()),
            }
        );
        let bare = decode_sr(&part10(vec![])).unwrap();
        assert_eq!((bare.header.completed, bare.header.verified), (None, None));
    }

    #[test]
    fn multiple_referenced_frames_are_read() {
        let image = child(
            "CONTAINS",
            "IMAGE",
            vec![seq(
                tags::REFERENCED_SOP_SEQUENCE,
                vec![InMemDicomObject::from_element_iter([
                    s(tags::REFERENCED_SOP_CLASS_UID, VR::UI, "1.2.3"),
                    s(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, "1.2.3.4"),
                    s(tags::REFERENCED_FRAME_NUMBER, VR::IS, "2\\5"),
                ])],
            )],
        );
        let doc = decode_sr(&part10(vec![seq(tags::CONTENT_SEQUENCE, vec![image])])).unwrap();
        let ContentValue::Image(r) = &doc.root.children[0].value else {
            panic!("not an image")
        };
        assert_eq!(r.frames, vec![2, 5]);
    }
}
