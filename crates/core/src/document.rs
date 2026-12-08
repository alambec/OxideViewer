//! Encapsulated documents (modality `DOC`, PS3.3 A.45): a PDF, a CDA, or a
//! 3D model (STL, OBJ, MTL) carried whole in Encapsulated Document
//! (0042,0011). [`decode_document`] reads one from a Part 10 file, never
//! panicking; [`encode_document`] writes one (seed, tests). Rendering a PDF
//! is [`crate::pdf`]'s.

use dicom_core::value::{DataSetSequence, PrimitiveValue};
use dicom_core::{DataElement, Tag, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::InMemDicomObject;

/// What an encapsulated document holds, from its MIME type, else its SOP class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocumentKind {
    Pdf,
    /// HL7 Clinical Document Architecture (XML).
    Cda,
    Stl,
    Obj,
    Mtl,
    Other,
}

impl DocumentKind {
    /// Kind of a document of MIME type `mime` (parameters ignored), else of
    /// SOP class `sop_class`.
    pub fn of(mime: &str, sop_class: &str) -> DocumentKind {
        let mime = mime
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match mime.as_str() {
            "application/pdf" => return DocumentKind::Pdf,
            "text/xml" | "application/xml" | "application/hl7-cda+xml" => {
                return DocumentKind::Cda;
            }
            "model/stl" | "model/x.stl-binary" | "application/sla" => return DocumentKind::Stl,
            "model/obj" => return DocumentKind::Obj,
            "model/mtl" => return DocumentKind::Mtl,
            _ => {}
        }
        match sop_class.trim_end_matches('\0').trim() {
            uids::ENCAPSULATED_PDF_STORAGE => DocumentKind::Pdf,
            uids::ENCAPSULATED_CDA_STORAGE => DocumentKind::Cda,
            uids::ENCAPSULATED_STL_STORAGE => DocumentKind::Stl,
            uids::ENCAPSULATED_OBJ_STORAGE => DocumentKind::Obj,
            uids::ENCAPSULATED_MTL_STORAGE => DocumentKind::Mtl,
            _ => DocumentKind::Other,
        }
    }

    /// File name extension (without the dot) of such a document.
    pub fn extension(self) -> &'static str {
        match self {
            DocumentKind::Pdf => "pdf",
            DocumentKind::Cda => "xml",
            DocumentKind::Stl => "stl",
            DocumentKind::Obj => "obj",
            DocumentKind::Mtl => "mtl",
            DocumentKind::Other => "bin",
        }
    }

    /// MIME type a document of this kind is saved with, `fallback` (the
    /// declared one) for an unknown kind.
    pub fn mime(self, fallback: &str) -> &str {
        match self {
            DocumentKind::Pdf => "application/pdf",
            DocumentKind::Cda => "text/xml",
            DocumentKind::Stl => "model/stl",
            DocumentKind::Obj => "model/obj",
            DocumentKind::Mtl => "model/mtl",
            DocumentKind::Other if fallback.trim().is_empty() => "application/octet-stream",
            DocumentKind::Other => fallback,
        }
    }
}

/// Whether `sop_class` is one of the Encapsulated Document storage classes.
pub fn is_encapsulated_document_class(sop_class: &str) -> bool {
    matches!(
        sop_class.trim_end_matches('\0').trim(),
        uids::ENCAPSULATED_PDF_STORAGE
            | uids::ENCAPSULATED_CDA_STORAGE
            | uids::ENCAPSULATED_STL_STORAGE
            | uids::ENCAPSULATED_OBJ_STORAGE
            | uids::ENCAPSULATED_MTL_STORAGE
    )
}

/// An encapsulated document read from its instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncapsulatedDocument {
    pub sop_uid: String,
    pub sop_class_uid: String,
    /// MIME Type of Encapsulated Document, as written.
    pub mime_type: String,
    pub kind: DocumentKind,
    /// Document Title (0042,0010), empty when absent.
    pub title: String,
    /// Code meaning of the Concept Name Code Sequence (the document's type).
    pub concept: Option<String>,
    /// Content Date and Time (`YYYYMMDD`, `HHMMSS.FFFFFF`), else those of the
    /// Acquisition DateTime.
    pub content_date: Option<String>,
    pub content_time: Option<String>,
    pub instance_number: Option<i32>,
    /// Burned In Annotation: `Some(true)` when the document identifies the
    /// patient (`YES`).
    pub burned_in_annotation: Option<bool>,
    /// The document itself, without the padding of the DICOM element.
    pub data: Vec<u8>,
}

impl EncapsulatedDocument {
    /// Title shown: the Document Title, else the concept name, else `None`.
    pub fn display_title(&self) -> Option<&str> {
        Some(self.title.trim())
            .filter(|t| !t.is_empty())
            .or_else(|| {
                self.concept
                    .as_deref()
                    .map(str::trim)
                    .filter(|c| !c.is_empty())
            })
    }

    /// MIME type the document is saved with.
    pub fn file_mime(&self) -> &str {
        self.kind.mime(&self.mime_type)
    }
}

/// Why an encapsulated document cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DocumentError {
    #[error("fichier DICOM illisible : {0}")]
    Parse(String),
    #[error("ce n'est pas un document encapsulé (classe {0})")]
    NotDocument(String),
    #[error("le document encapsulé est vide")]
    Empty,
    #[error("le document annoncé comme PDF n'en est pas un")]
    NotPdf,
    #[error("écriture DICOM impossible : {0}")]
    Write(String),
}

fn text(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let value = obj.element(tag).ok()?.to_str().ok()?;
    let value = value.trim_end_matches(['\0', ' ']).trim_start();
    Some(value.to_owned()).filter(|v| !v.is_empty())
}

/// Code meaning of the first item of sequence `tag`.
fn code_meaning(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let item = obj.element(tag).ok()?.items()?.first()?;
    text(item, tags::CODE_MEANING)
}

/// Where a PDF starts: the `%PDF-` header, which readers accept within the
/// first kilobyte.
pub fn pdf_start(data: &[u8]) -> Option<usize> {
    let head = &data[..data.len().min(1024)];
    head.windows(5).position(|w| w == b"%PDF-")
}

/// The document's bytes: Encapsulated Document Length when it is given and
/// fits, else the element whole without the trailing NUL padding of a text
/// or PDF document (a binary model may end with a zero byte).
fn trimmed(mut data: Vec<u8>, length: Option<usize>, kind: DocumentKind) -> Vec<u8> {
    match length {
        Some(n) if n > 0 && n <= data.len() => data.truncate(n),
        _ if matches!(
            kind,
            DocumentKind::Pdf | DocumentKind::Cda | DocumentKind::Obj | DocumentKind::Mtl
        ) =>
        {
            let end = data.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            data.truncate(end);
        }
        _ => {}
    }
    data
}

/// Reads an encapsulated document (Part 10 file or bare data set), never
/// panicking. A document declared as a PDF must hold a `%PDF-` header.
pub fn decode_document(part10: &[u8]) -> Result<EncapsulatedDocument, DocumentError> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_depth(body, crate::depth::MAX_SEQUENCE_DEPTH)
        .map_err(|e| DocumentError::Parse(e.to_string()))?;
    let obj = dicom_object::from_reader(body).map_err(|e| DocumentError::Parse(e.to_string()))?;
    let sop_class_uid = text(&obj, tags::SOP_CLASS_UID).unwrap_or_default();
    let element = obj.element(tags::ENCAPSULATED_DOCUMENT).ok();
    if !is_encapsulated_document_class(&sop_class_uid) && element.is_none() {
        return Err(DocumentError::NotDocument(sop_class_uid));
    }
    let mime_type = text(&obj, tags::MIME_TYPE_OF_ENCAPSULATED_DOCUMENT).unwrap_or_default();
    let kind = DocumentKind::of(&mime_type, &sop_class_uid);
    let data = element
        .and_then(|e| e.to_bytes().ok())
        .map(|b| b.into_owned())
        .unwrap_or_default();
    let length = text(&obj, tags::ENCAPSULATED_DOCUMENT_LENGTH)
        .and_then(|v| v.trim().parse::<usize>().ok())
        .or_else(|| {
            obj.element(tags::ENCAPSULATED_DOCUMENT_LENGTH)
                .ok()?
                .to_int::<u32>()
                .ok()
                .map(|n| n as usize)
        });
    let data = trimmed(data, length, kind);
    if data.is_empty() {
        return Err(DocumentError::Empty);
    }
    if kind == DocumentKind::Pdf && pdf_start(&data).is_none() {
        return Err(DocumentError::NotPdf);
    }
    // Content Date/Time (Type 2), else Acquisition DateTime.
    let datetime = text(&obj, tags::ACQUISITION_DATE_TIME).unwrap_or_default();
    let content_date = text(&obj, tags::CONTENT_DATE)
        .or_else(|| Some(datetime.get(..8)?.to_owned()).filter(|d| d.len() == 8));
    let content_time = text(&obj, tags::CONTENT_TIME).or_else(|| {
        let time: String = datetime
            .get(8..)?
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        Some(time).filter(|t| !t.is_empty())
    });
    Ok(EncapsulatedDocument {
        sop_uid: text(&obj, tags::SOP_INSTANCE_UID).unwrap_or_default(),
        sop_class_uid,
        mime_type,
        kind,
        title: text(&obj, tags::DOCUMENT_TITLE).unwrap_or_default(),
        concept: code_meaning(&obj, tags::CONCEPT_NAME_CODE_SEQUENCE),
        content_date,
        content_time,
        instance_number: text(&obj, tags::INSTANCE_NUMBER)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.fract() == 0.0 && v.abs() < f64::from(i32::MAX))
            .map(|v| v as i32),
        burned_in_annotation: text(&obj, tags::BURNED_IN_ANNOTATION)
            .map(|v| v.eq_ignore_ascii_case("YES")),
        data,
    })
}

/// Patient, study and series of a document to write (seed, tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentContext {
    pub patient_name: String,
    pub patient_id: String,
    pub study_uid: String,
    pub study_date: String,
    pub study_time: String,
    pub study_id: String,
    pub series_uid: String,
    pub series_number: i32,
    pub series_description: String,
    pub instance_number: i32,
}

/// What [`encode_document`] writes besides the context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSpec {
    pub sop_uid: String,
    pub kind: DocumentKind,
    pub title: String,
    /// Concept name: (code value, scheme, meaning).
    pub concept: Option<(String, String, String)>,
    pub content_date: String,
    pub content_time: String,
    pub data: Vec<u8>,
}

fn element(tag: Tag, vr: VR, value: &str) -> DataElement<InMemDicomObject> {
    DataElement::new(tag, vr, PrimitiveValue::from(value))
}

/// Part 10 file of an encapsulated document (Explicit VR Little Endian),
/// Encapsulated Document Length set, the element padded to an even length.
pub fn encode_document(
    doc: &DocumentSpec,
    ctx: &DocumentContext,
) -> Result<Vec<u8>, DocumentError> {
    let sop_class = match doc.kind {
        DocumentKind::Pdf => uids::ENCAPSULATED_PDF_STORAGE,
        DocumentKind::Cda => uids::ENCAPSULATED_CDA_STORAGE,
        DocumentKind::Stl => uids::ENCAPSULATED_STL_STORAGE,
        DocumentKind::Obj => uids::ENCAPSULATED_OBJ_STORAGE,
        DocumentKind::Mtl => uids::ENCAPSULATED_MTL_STORAGE,
        DocumentKind::Other => {
            return Err(DocumentError::Write("type de document inconnu".into()));
        }
    };
    let modality = match doc.kind {
        DocumentKind::Stl | DocumentKind::Obj | DocumentKind::Mtl => "M3D",
        _ => "DOC",
    };
    let mut data = doc.data.clone();
    let length = data.len();
    if data.len() % 2 == 1 {
        data.push(0);
    }
    let mut elements = vec![
        element(tags::SPECIFIC_CHARACTER_SET, VR::CS, "ISO_IR 192"),
        element(tags::SOP_CLASS_UID, VR::UI, sop_class),
        element(tags::SOP_INSTANCE_UID, VR::UI, &doc.sop_uid),
        element(tags::STUDY_DATE, VR::DA, &ctx.study_date),
        element(tags::STUDY_TIME, VR::TM, &ctx.study_time),
        element(tags::CONTENT_DATE, VR::DA, &doc.content_date),
        element(tags::CONTENT_TIME, VR::TM, &doc.content_time),
        element(tags::ACQUISITION_DATE_TIME, VR::DT, ""),
        element(tags::MODALITY, VR::CS, modality),
        element(tags::CONVERSION_TYPE, VR::CS, "WSD"),
        element(tags::MANUFACTURER, VR::LO, "OxideViewer"),
        element(tags::SERIES_DESCRIPTION, VR::LO, &ctx.series_description),
        element(tags::PATIENT_NAME, VR::PN, &ctx.patient_name),
        element(tags::PATIENT_ID, VR::LO, &ctx.patient_id),
        element(tags::PATIENT_BIRTH_DATE, VR::DA, ""),
        element(tags::PATIENT_SEX, VR::CS, ""),
        element(tags::STUDY_INSTANCE_UID, VR::UI, &ctx.study_uid),
        element(tags::SERIES_INSTANCE_UID, VR::UI, &ctx.series_uid),
        element(tags::STUDY_ID, VR::SH, &ctx.study_id),
        element(tags::SERIES_NUMBER, VR::IS, &ctx.series_number.to_string()),
        element(
            tags::INSTANCE_NUMBER,
            VR::IS,
            &ctx.instance_number.to_string(),
        ),
        element(tags::BURNED_IN_ANNOTATION, VR::CS, "YES"),
        element(tags::DOCUMENT_TITLE, VR::ST, &doc.title),
        element(
            tags::MIME_TYPE_OF_ENCAPSULATED_DOCUMENT,
            VR::LO,
            doc.kind.mime(""),
        ),
        DataElement::new(
            tags::ENCAPSULATED_DOCUMENT_LENGTH,
            VR::UL,
            PrimitiveValue::from(
                u32::try_from(length)
                    .map_err(|_| DocumentError::Write("document de plus de 4 Gio".into()))?,
            ),
        ),
        DataElement::new(
            tags::ENCAPSULATED_DOCUMENT,
            VR::OB,
            PrimitiveValue::from(data),
        ),
    ];
    if let Some((value, scheme, meaning)) = &doc.concept {
        let item = InMemDicomObject::from_element_iter([
            element(tags::CODE_VALUE, VR::SH, value),
            element(tags::CODING_SCHEME_DESIGNATOR, VR::SH, scheme),
            element(tags::CODE_MEANING, VR::LO, meaning),
        ]);
        elements.push(DataElement::new(
            tags::CONCEPT_NAME_CODE_SEQUENCE,
            VR::SQ,
            DataSetSequence::from(vec![item]),
        ));
    }
    let file = InMemDicomObject::from_element_iter(elements)
        .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
        .map_err(|e| DocumentError::Write(e.to_string()))?;
    let mut bytes = Vec::new();
    file.write_all(&mut bytes)
        .map_err(|e| DocumentError::Write(e.to_string()))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> DocumentContext {
        DocumentContext {
            patient_name: "Doe^Jane".into(),
            patient_id: "P1".into(),
            study_uid: "1.2.3".into(),
            study_date: "20261030".into(),
            study_time: "101500".into(),
            study_id: "1".into(),
            series_uid: "1.2.3.4".into(),
            series_number: 13,
            series_description: "Compte rendu".into(),
            instance_number: 2,
        }
    }

    fn spec(kind: DocumentKind, data: &[u8]) -> DocumentSpec {
        DocumentSpec {
            sop_uid: "1.2.3.4.5".into(),
            kind,
            title: "Compte rendu".into(),
            concept: Some((
                "18748-4".into(),
                "LN".into(),
                "Diagnostic imaging study".into(),
            )),
            content_date: "20261031".into(),
            content_time: "084500".into(),
            data: data.to_vec(),
        }
    }

    const PDF: &[u8] = b"%PDF-1.4\n%%EOF\n";

    #[test]
    fn a_pdf_round_trips_without_its_padding() {
        // 15 bytes: padded to 16 in the element.
        let bytes = encode_document(&spec(DocumentKind::Pdf, PDF), &ctx()).unwrap();
        let doc = decode_document(&bytes).unwrap();
        assert_eq!(doc.data, PDF);
        assert_eq!(doc.kind, DocumentKind::Pdf);
        assert_eq!(doc.mime_type, "application/pdf");
        assert_eq!(doc.sop_class_uid, uids::ENCAPSULATED_PDF_STORAGE);
        assert_eq!(doc.sop_uid, "1.2.3.4.5");
        assert_eq!(doc.display_title(), Some("Compte rendu"));
        assert_eq!(doc.concept.as_deref(), Some("Diagnostic imaging study"));
        assert_eq!(doc.content_date.as_deref(), Some("20261031"));
        assert_eq!(doc.content_time.as_deref(), Some("084500"));
        assert_eq!(doc.instance_number, Some(2));
        assert_eq!(doc.burned_in_annotation, Some(true));
        assert_eq!(doc.file_mime(), "application/pdf");
    }

    #[test]
    fn without_a_length_only_text_documents_lose_their_trailing_zeros() {
        assert_eq!(
            trimmed(b"%PDF-1.4\0".to_vec(), None, DocumentKind::Pdf),
            b"%PDF-1.4"
        );
        assert_eq!(
            trimmed(b"ab\0\0".to_vec(), None, DocumentKind::Stl),
            b"ab\0\0"
        );
        assert_eq!(
            trimmed(b"abc\0".to_vec(), Some(3), DocumentKind::Stl),
            b"abc"
        );
        // A length beyond the data is ignored.
        assert_eq!(
            trimmed(b"abc\0".to_vec(), Some(9), DocumentKind::Stl),
            b"abc\0"
        );
    }

    #[test]
    fn a_pdf_without_its_header_is_refused() {
        let bytes = encode_document(&spec(DocumentKind::Pdf, b"<html>"), &ctx()).unwrap();
        assert_eq!(decode_document(&bytes), Err(DocumentError::NotPdf));
        // Leading bytes before the header are accepted, as by PDF readers.
        assert_eq!(pdf_start(b"\r\n%PDF-1.7"), Some(2));
    }

    #[test]
    fn the_title_falls_back_on_the_concept_name() {
        let mut s = spec(DocumentKind::Cda, b"<ClinicalDocument/>");
        s.title = " ".into();
        let doc = decode_document(&encode_document(&s, &ctx()).unwrap()).unwrap();
        assert_eq!(doc.kind, DocumentKind::Cda);
        assert_eq!(doc.display_title(), Some("Diagnostic imaging study"));
        s.concept = None;
        let doc = decode_document(&encode_document(&s, &ctx()).unwrap()).unwrap();
        assert_eq!(doc.display_title(), None);
    }

    #[test]
    fn kinds_come_from_the_mime_type_then_the_class() {
        assert_eq!(DocumentKind::of("application/PDF", ""), DocumentKind::Pdf);
        assert_eq!(
            DocumentKind::of("text/xml; charset=utf-8", ""),
            DocumentKind::Cda
        );
        assert_eq!(
            DocumentKind::of("", uids::ENCAPSULATED_STL_STORAGE),
            DocumentKind::Stl
        );
        assert_eq!(DocumentKind::of("image/png", "1.2"), DocumentKind::Other);
        assert_eq!(DocumentKind::Other.mime("image/png"), "image/png");
        assert_eq!(DocumentKind::Other.mime(""), "application/octet-stream");
        assert_eq!(DocumentKind::Stl.extension(), "stl");
    }

    #[test]
    fn other_objects_and_garbage_are_refused() {
        assert!(matches!(
            decode_document(b"not dicom"),
            Err(DocumentError::Parse(_))
        ));
        let plain = InMemDicomObject::from_element_iter([
            element(tags::SOP_CLASS_UID, VR::UI, uids::CT_IMAGE_STORAGE),
            element(tags::SOP_INSTANCE_UID, VR::UI, "1.2"),
        ])
        .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
        .unwrap();
        let mut bytes = Vec::new();
        plain.write_all(&mut bytes).unwrap();
        assert_eq!(
            decode_document(&bytes),
            Err(DocumentError::NotDocument(uids::CT_IMAGE_STORAGE.into()))
        );
    }
}
