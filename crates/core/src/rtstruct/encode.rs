//! RT Structure Set writer, for the phantom seed and the tests: the viewer
//! only reads structure sets.

use dicom_core::VR;
use dicom_dictionary_std::{tags, uids};
use dicom_object::InMemDicomObject;

use super::{RTSTRUCT_SOP_CLASS, RtStruct, RtStructError};
use crate::seg::encode::{decimals, item, lo, sequence, text};

/// CT Image Storage, the default class of the referenced images.
const CT_IMAGE_STORAGE: &str = "1.2.840.10008.5.1.4.1.1.2";
/// Detached Study Management, the class PS3.3 C.8.8.5 asks for in the RT
/// Referenced Study Sequence.
const DETACHED_STUDY_MANAGEMENT: &str = "1.2.840.10008.3.1.2.3.1";

/// Patient and study attributes copied into the structure set.
#[derive(Debug, Clone, Default)]
pub struct RtStructContext {
    pub patient_name: String,
    pub patient_id: String,
    pub patient_birth_date: String,
    pub patient_sex: String,
    pub study_date: String,
    pub study_time: String,
    pub study_id: String,
    pub accession_number: String,
    pub series_number: i32,
    /// Series Description (« Structures » if empty).
    pub series_description: String,
    /// SOP Class UID of the referenced images (CT if empty).
    pub referenced_image_class: String,
}

fn image_item(class: &str, sop: &str) -> InMemDicomObject {
    item([
        text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, class),
        text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, sop),
    ])
}

/// The data set of `rt` (exposed to the tests, which alter it).
pub(crate) fn rtstruct_object(rt: &RtStruct, ctx: &RtStructContext) -> InMemDicomObject {
    let class = if ctx.referenced_image_class.is_empty() {
        CT_IMAGE_STORAGE
    } else {
        &ctx.referenced_image_class
    };
    let mut frames = Vec::new();
    for (i, frame) in rt.frame_of_reference_uids.iter().enumerate() {
        let mut elements = vec![text(tags::FRAME_OF_REFERENCE_UID, VR::UI, frame)];
        // The series references hang under the first frame of reference.
        if i == 0 && !rt.referenced_series.is_empty() {
            let series = rt
                .referenced_series
                .iter()
                .enumerate()
                .map(|(j, s)| {
                    let mut e = vec![text(tags::SERIES_INSTANCE_UID, VR::UI, s)];
                    if j == 0 {
                        e.push(sequence(
                            tags::CONTOUR_IMAGE_SEQUENCE,
                            rt.referenced_instances
                                .iter()
                                .map(|sop| image_item(class, sop))
                                .collect(),
                        ));
                    }
                    item(e)
                })
                .collect();
            elements.push(sequence(
                tags::RT_REFERENCED_STUDY_SEQUENCE,
                vec![item([
                    text(
                        tags::REFERENCED_SOP_CLASS_UID,
                        VR::UI,
                        DETACHED_STUDY_MANAGEMENT,
                    ),
                    text(tags::REFERENCED_SOP_INSTANCE_UID, VR::UI, &rt.study_uid),
                    sequence(tags::RT_REFERENCED_SERIES_SEQUENCE, series),
                ])],
            ));
        }
        frames.push(item(elements));
    }

    let rois = rt
        .rois
        .iter()
        .map(|r| {
            let mut e = vec![
                text(tags::ROI_NUMBER, VR::IS, &r.number.to_string()),
                text(
                    tags::REFERENCED_FRAME_OF_REFERENCE_UID,
                    VR::UI,
                    r.frame_of_reference_uid.as_deref().unwrap_or_default(),
                ),
                lo(tags::ROI_NAME, &r.name),
                text(
                    tags::ROI_GENERATION_ALGORITHM,
                    VR::CS,
                    &r.generation_algorithm,
                ),
            ];
            if !r.description.is_empty() {
                e.push(text(tags::ROI_DESCRIPTION, VR::ST, &r.description));
            }
            item(e)
        })
        .collect();

    let contours = rt
        .rois
        .iter()
        .filter(|r| !r.contours.is_empty() || r.color.is_some())
        .map(|r| {
            let mut e = vec![text(
                tags::REFERENCED_ROI_NUMBER,
                VR::IS,
                &r.number.to_string(),
            )];
            if let Some([red, green, blue]) = r.color {
                e.push(text(
                    tags::ROI_DISPLAY_COLOR,
                    VR::IS,
                    &format!("{red}\\{green}\\{blue}"),
                ));
            }
            let list = r
                .contours
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let mut ce = Vec::new();
                    if let Some(sop) = &c.image {
                        ce.push(sequence(
                            tags::CONTOUR_IMAGE_SEQUENCE,
                            vec![image_item(class, sop)],
                        ));
                    }
                    let values: Vec<f64> = c.points.iter().flat_map(|p| [p.x, p.y, p.z]).collect();
                    ce.extend([
                        text(tags::CONTOUR_GEOMETRIC_TYPE, VR::CS, c.kind.as_dicom()),
                        text(
                            tags::NUMBER_OF_CONTOUR_POINTS,
                            VR::IS,
                            &c.points.len().to_string(),
                        ),
                        text(tags::CONTOUR_NUMBER, VR::IS, &(i + 1).to_string()),
                        decimals(tags::CONTOUR_DATA, &values),
                    ]);
                    item(ce)
                })
                .collect();
            e.push(sequence(tags::CONTOUR_SEQUENCE, list));
            item(e)
        })
        .collect();

    let observations = rt
        .rois
        .iter()
        .enumerate()
        .map(|(i, r)| {
            item([
                text(tags::OBSERVATION_NUMBER, VR::IS, &(i + 1).to_string()),
                text(tags::REFERENCED_ROI_NUMBER, VR::IS, &r.number.to_string()),
                text(
                    tags::RTROI_INTERPRETED_TYPE,
                    VR::CS,
                    r.interpreted_type.as_deref().unwrap_or_default(),
                ),
                text(tags::ROI_INTERPRETER, VR::PN, ""),
            ])
        })
        .collect();

    let mut elements = vec![
        text(tags::SPECIFIC_CHARACTER_SET, VR::CS, "ISO_IR 192"),
        text(tags::SOP_CLASS_UID, VR::UI, RTSTRUCT_SOP_CLASS),
        text(tags::SOP_INSTANCE_UID, VR::UI, &rt.sop_uid),
        text(tags::STUDY_DATE, VR::DA, &ctx.study_date),
        text(tags::STUDY_TIME, VR::TM, &ctx.study_time),
        text(tags::ACCESSION_NUMBER, VR::SH, &ctx.accession_number),
        text(tags::MODALITY, VR::CS, "RTSTRUCT"),
        lo(tags::MANUFACTURER, "OxideViewer"),
        text(tags::REFERRING_PHYSICIAN_NAME, VR::PN, ""),
        lo(
            tags::SERIES_DESCRIPTION,
            match ctx.series_description.as_str() {
                "" => "Structures",
                d => d,
            },
        ),
        text(tags::OPERATORS_NAME, VR::PN, ""),
        text(tags::PATIENT_NAME, VR::PN, &ctx.patient_name),
        lo(tags::PATIENT_ID, &ctx.patient_id),
        text(tags::PATIENT_BIRTH_DATE, VR::DA, &ctx.patient_birth_date),
        text(tags::PATIENT_SEX, VR::CS, &ctx.patient_sex),
        text(tags::STUDY_INSTANCE_UID, VR::UI, &rt.study_uid),
        text(tags::SERIES_INSTANCE_UID, VR::UI, &rt.series_uid),
        text(tags::STUDY_ID, VR::SH, &ctx.study_id),
        text(tags::SERIES_NUMBER, VR::IS, &ctx.series_number.to_string()),
        text(
            tags::INSTANCE_NUMBER,
            VR::IS,
            &rt.instance_number.unwrap_or(1).to_string(),
        ),
        text(tags::STRUCTURE_SET_LABEL, VR::SH, &rt.label),
        sequence(tags::REFERENCED_FRAME_OF_REFERENCE_SEQUENCE, frames),
        sequence(tags::STRUCTURE_SET_ROI_SEQUENCE, rois),
        sequence(tags::ROI_CONTOUR_SEQUENCE, contours),
        sequence(tags::RTROI_OBSERVATIONS_SEQUENCE, observations),
        text(tags::APPROVAL_STATUS, VR::CS, "UNAPPROVED"),
    ];
    if !rt.name.is_empty() {
        elements.push(lo(tags::STRUCTURE_SET_NAME, &rt.name));
    }
    if !rt.description.is_empty() {
        elements.push(text(
            tags::STRUCTURE_SET_DESCRIPTION,
            VR::ST,
            &rt.description,
        ));
    }
    elements.push(text(tags::STRUCTURE_SET_DATE, VR::DA, &rt.date));
    elements.push(text(tags::STRUCTURE_SET_TIME, VR::TM, &rt.time));
    InMemDicomObject::from_element_iter(elements)
}

pub(crate) fn write_part10(obj: InMemDicomObject) -> Result<Vec<u8>, RtStructError> {
    let file = obj
        .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
        .map_err(|e| RtStructError::Write(e.to_string()))?;
    let mut bytes = Vec::new();
    file.write_all(&mut bytes)
        .map_err(|e| RtStructError::Write(e.to_string()))?;
    Ok(bytes)
}

/// Part 10 file of `rt`; contours keep their order and their image.
pub fn encode_rtstruct(rt: &RtStruct, ctx: &RtStructContext) -> Result<Vec<u8>, RtStructError> {
    write_part10(rtstruct_object(rt, ctx))
}
