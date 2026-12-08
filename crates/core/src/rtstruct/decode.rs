//! RT Structure Set decoder.

use dicom_core::Tag;
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;
use thiserror::Error;

use super::{Contour, ContourKind, RTSTRUCT_SOP_CLASS, Roi, RtNotice, RtStruct};
use crate::geometry::Vec3;

/// Why a structure set could not be read.
#[derive(Debug, Error, PartialEq)]
pub enum RtStructError {
    #[error("Lecture du DICOM impossible : {0}")]
    Parse(String),
    #[error("Ce n'est pas un RTSTRUCT (classe {0})")]
    NotRtStruct(String),
    #[error("Le RTSTRUCT n'a pas d'identifiant d'instance")]
    MissingUid,
    #[error("Écriture du RTSTRUCT impossible : {0}")]
    Write(String),
}

fn text(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let value = obj.element(tag).ok()?.to_str().ok()?;
    let value = value.trim_end_matches(['\0', ' ']).trim_start();
    Some(value.to_string())
}

fn items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
    obj.element(tag).ok().and_then(|e| e.items()).unwrap_or(&[])
}

/// First integer of an IS element, read from its text so that padding or a
/// decimal point (`"1.0"`) does not lose it.
fn int(obj: &InMemDicomObject, tag: Tag) -> Option<i32> {
    let value = text(obj, tag)?;
    let first = value.split('\\').next()?.trim();
    first.parse::<i32>().ok().or_else(|| {
        first
            .parse::<f64>()
            .ok()
            .filter(|v| v.fract() == 0.0)
            .map(|v| v as i32)
    })
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.is_empty())
}

/// ROI Display Color: three integers clamped to 0..=255.
fn color(obj: &InMemDicomObject) -> Option<[u8; 3]> {
    let value = text(obj, tags::ROI_DISPLAY_COLOR)?;
    let parts: Vec<u8> = value
        .split('\\')
        .filter_map(|p| p.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.round().clamp(0.0, 255.0) as u8)
        .collect();
    match parts[..] {
        [r, g, b] => Some([r, g, b]),
        _ => None,
    }
}

/// Largest |coordinate| accepted in Contour Data, in mm: a kilometre, far
/// beyond any patient. Larger values would size the geometry and the DVH
/// sampling of the structure absurdly; they make the contour malformed,
/// like a non-finite value.
pub const MAX_COORDINATE_MM: f64 = 1e6;

/// Contour Data as points; `None` if it is absent, empty, not a multiple of
/// three values or not made of finite numbers within `MAX_COORDINATE_MM`.
fn contour_points(obj: &InMemDicomObject) -> Option<Vec<Vec3>> {
    let raw = obj.element(tags::CONTOUR_DATA).ok()?.to_str().ok()?;
    let mut values = Vec::with_capacity(raw.len() / 6);
    for part in raw.split('\\') {
        let value: f64 = part
            .trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .parse()
            .ok()?;
        if !value.is_finite() || value.abs() > MAX_COORDINATE_MM {
            return None;
        }
        values.push(value);
    }
    if values.is_empty() || values.len() % 3 != 0 {
        return None;
    }
    Some(
        values
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[x, y, z]| Vec3::new(x, y, z))
            .collect(),
    )
}

fn push_unique(list: &mut Vec<String>, value: Option<String>) {
    if let Some(v) = non_empty(value)
        && !list.contains(&v)
    {
        list.push(v);
    }
}

fn image_refs(obj: &InMemDicomObject) -> impl Iterator<Item = String> + '_ {
    items(obj, tags::CONTOUR_IMAGE_SEQUENCE)
        .iter()
        .filter_map(|i| non_empty(text(i, tags::REFERENCED_SOP_INSTANCE_UID)))
}

/// Reads an RT Structure Set from a Part 10 file (or a bare data set).
pub fn decode_rtstruct(part10: &[u8]) -> Result<RtStruct, RtStructError> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_depth(body, crate::depth::MAX_SEQUENCE_DEPTH)
        .map_err(|e| RtStructError::Parse(e.to_string()))?;
    let obj = dicom_object::from_reader(body).map_err(|e| RtStructError::Parse(e.to_string()))?;
    let class = text(&obj, tags::SOP_CLASS_UID).unwrap_or_default();
    if class != RTSTRUCT_SOP_CLASS {
        return Err(RtStructError::NotRtStruct(class));
    }
    let sop_uid = non_empty(text(&obj, tags::SOP_INSTANCE_UID)).ok_or(RtStructError::MissingUid)?;
    Ok(read(&obj, sop_uid))
}

fn read(obj: &InMemDicomObject, sop_uid: String) -> RtStruct {
    let mut rt = RtStruct {
        sop_uid,
        series_uid: text(obj, tags::SERIES_INSTANCE_UID).unwrap_or_default(),
        study_uid: text(obj, tags::STUDY_INSTANCE_UID).unwrap_or_default(),
        instance_number: int(obj, tags::INSTANCE_NUMBER),
        label: text(obj, tags::STRUCTURE_SET_LABEL).unwrap_or_default(),
        name: text(obj, tags::STRUCTURE_SET_NAME).unwrap_or_default(),
        description: text(obj, tags::STRUCTURE_SET_DESCRIPTION).unwrap_or_default(),
        date: text(obj, tags::STRUCTURE_SET_DATE).unwrap_or_default(),
        time: text(obj, tags::STRUCTURE_SET_TIME).unwrap_or_default(),
        ..RtStruct::default()
    };

    for frame in items(obj, tags::REFERENCED_FRAME_OF_REFERENCE_SEQUENCE) {
        push_unique(
            &mut rt.frame_of_reference_uids,
            text(frame, tags::FRAME_OF_REFERENCE_UID),
        );
        for study in items(frame, tags::RT_REFERENCED_STUDY_SEQUENCE) {
            for series in items(study, tags::RT_REFERENCED_SERIES_SEQUENCE) {
                push_unique(
                    &mut rt.referenced_series,
                    text(series, tags::SERIES_INSTANCE_UID),
                );
                for sop in image_refs(series) {
                    push_unique(&mut rt.referenced_instances, Some(sop));
                }
            }
        }
    }

    for item in items(obj, tags::STRUCTURE_SET_ROI_SEQUENCE) {
        let Some(number) = int(item, tags::ROI_NUMBER) else {
            continue;
        };
        if rt.rois.iter().any(|r| r.number == number) {
            continue;
        }
        rt.rois.push(Roi {
            number,
            name: text(item, tags::ROI_NAME).unwrap_or_default(),
            description: text(item, tags::ROI_DESCRIPTION).unwrap_or_default(),
            generation_algorithm: text(item, tags::ROI_GENERATION_ALGORITHM).unwrap_or_default(),
            frame_of_reference_uid: non_empty(text(item, tags::REFERENCED_FRAME_OF_REFERENCE_UID)),
            ..Roi::default()
        });
    }

    let mut with_contours = Vec::new();
    for item in items(obj, tags::ROI_CONTOUR_SEQUENCE) {
        let Some(number) = int(item, tags::REFERENCED_ROI_NUMBER) else {
            continue;
        };
        let Some(index) = rt.rois.iter().position(|r| r.number == number) else {
            rt.notices.push(RtNotice::OrphanContours { roi: number });
            continue;
        };
        with_contours.push(number);
        let mut contours = Vec::new();
        for (i, c) in items(item, tags::CONTOUR_SEQUENCE).iter().enumerate() {
            let images: Vec<String> = image_refs(c).collect();
            for sop in &images {
                push_unique(&mut rt.referenced_instances, Some(sop.clone()));
            }
            let Some(points) = contour_points(c) else {
                rt.notices.push(RtNotice::MalformedContour {
                    roi: number,
                    index: i,
                });
                continue;
            };
            if let Some(n) = int(c, tags::NUMBER_OF_CONTOUR_POINTS)
                && usize::try_from(n).ok() != Some(points.len())
            {
                rt.notices.push(RtNotice::PointCount {
                    roi: number,
                    index: i,
                });
            }
            contours.push(Contour {
                kind: ContourKind::parse(
                    &text(c, tags::CONTOUR_GEOMETRIC_TYPE).unwrap_or_default(),
                ),
                points,
                image: images.into_iter().next(),
            });
        }
        let roi = &mut rt.rois[index];
        roi.color = roi.color.or(color(item));
        roi.contours.extend(contours);
    }
    for roi in &rt.rois {
        if !with_contours.contains(&roi.number) {
            rt.notices
                .push(RtNotice::MissingContours { roi: roi.number });
        }
    }

    for item in items(obj, tags::RTROI_OBSERVATIONS_SEQUENCE) {
        let Some(number) = int(item, tags::REFERENCED_ROI_NUMBER) else {
            continue;
        };
        if let Some(roi) = rt.rois.iter_mut().find(|r| r.number == number)
            && roi.interpreted_type.is_none()
        {
            roi.interpreted_type = non_empty(text(item, tags::RTROI_INTERPRETED_TYPE));
        }
    }
    rt
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rtstruct::encode::{
        RtStructContext, encode_rtstruct, rtstruct_object, write_part10,
    };
    use dicom_core::value::PrimitiveValue;
    use dicom_core::{DataElement, VR};

    pub(crate) fn square(z: f64, x0: f64, x1: f64) -> Vec<Vec3> {
        vec![
            Vec3::new(x0, x0, z),
            Vec3::new(x1, x0, z),
            Vec3::new(x1, x1, z),
            Vec3::new(x0, x1, z),
        ]
    }

    pub(crate) fn closed(points: Vec<Vec3>, image: Option<&str>) -> Contour {
        Contour {
            kind: ContourKind::ClosedPlanar,
            points,
            image: image.map(String::from),
        }
    }

    /// Two structures on a frame of reference `F`, series `S`, two images.
    pub(crate) fn sample() -> RtStruct {
        RtStruct {
            sop_uid: "1.2.3.9".into(),
            series_uid: "1.2.3.7".into(),
            study_uid: "1.2.3".into(),
            instance_number: Some(1),
            label: "Plan".into(),
            name: "Structures".into(),
            description: String::new(),
            date: "20261103".into(),
            time: "101500".into(),
            frame_of_reference_uids: vec!["F".into()],
            referenced_series: vec!["S".into()],
            referenced_instances: vec!["I1".into(), "I2".into()],
            rois: vec![
                Roi {
                    number: 1,
                    name: "GTV".into(),
                    frame_of_reference_uid: Some("F".into()),
                    color: Some([255, 0, 0]),
                    interpreted_type: Some("GTV".into()),
                    contours: vec![
                        closed(square(0.0, -10.0, 10.0), Some("I1")),
                        closed(square(2.0, -5.0, 5.0), Some("I2")),
                    ],
                    ..Roi::default()
                },
                Roi {
                    number: 2,
                    name: "Repère".into(),
                    frame_of_reference_uid: Some("F".into()),
                    interpreted_type: Some("MARKER".into()),
                    contours: vec![Contour {
                        kind: ContourKind::Point,
                        points: vec![Vec3::new(1.5, -20.0, 3.0)],
                        image: Some("I1".into()),
                    }],
                    ..Roi::default()
                },
            ],
            notices: Vec::new(),
        }
    }

    pub(crate) fn context() -> RtStructContext {
        RtStructContext {
            patient_name: "PHANTOM^RT".into(),
            patient_id: "P1".into(),
            series_number: 7,
            ..RtStructContext::default()
        }
    }

    #[test]
    fn decodes_header_references_and_rois() {
        let bytes = encode_rtstruct(&sample(), &context()).unwrap();
        let rt = decode_rtstruct(&bytes).unwrap();
        assert_eq!(rt, sample());
    }

    #[test]
    fn contour_data_reads_decimal_strings() {
        let mut obj = rtstruct_object(&sample(), &context());
        edit_contour(&mut obj, 0, 0, |contour| {
            contour.put(DataElement::new(
                tags::CONTOUR_DATA,
                VR::DS,
                PrimitiveValue::Strs(vec!["1.5".to_string(), "-2e1".into(), " 3 ".into()].into()),
            ));
            contour.put(DataElement::new(
                tags::CONTOUR_GEOMETRIC_TYPE,
                VR::CS,
                PrimitiveValue::from("POINT"),
            ));
            contour.remove_element(tags::NUMBER_OF_CONTOUR_POINTS);
        });
        let rt = decode_rtstruct(&write_part10(obj).unwrap()).unwrap();
        assert_eq!(
            rt.rois[0].contours[0].points,
            vec![Vec3::new(1.5, -20.0, 3.0)]
        );
        assert!(rt.notices.is_empty(), "{:?}", rt.notices);
    }

    /// Applies `f` to contour `contour` of the `roi`-th ROI Contour item.
    fn edit_contour(
        obj: &mut InMemDicomObject,
        roi: usize,
        contour: usize,
        f: impl FnOnce(&mut InMemDicomObject),
    ) {
        let mut rois = obj.take_element(tags::ROI_CONTOUR_SEQUENCE).unwrap();
        let roi_item = &mut rois.items_mut().unwrap()[roi];
        let mut contours = roi_item.take_element(tags::CONTOUR_SEQUENCE).unwrap();
        f(&mut contours.items_mut().unwrap()[contour]);
        roi_item.put(contours);
        obj.put(rois);
    }

    fn set_data(obj: &mut InMemDicomObject, roi: usize, contour: usize, values: &[&str]) {
        let strings: Vec<String> = values.iter().map(|s| s.to_string()).collect();
        edit_contour(obj, roi, contour, |c| {
            c.put(DataElement::new(
                tags::CONTOUR_DATA,
                VR::DS,
                PrimitiveValue::Strs(strings.into()),
            ));
        });
    }

    #[test]
    fn malformed_contour_data_is_skipped_with_a_notice() {
        let mut rt = sample();
        rt.rois[0]
            .contours
            .push(closed(square(4.0, 0.0, 1.0), None));
        rt.rois[0]
            .contours
            .push(closed(square(6.0, 0.0, 1.0), None));
        let mut obj = rtstruct_object(&rt, &context());
        set_data(&mut obj, 0, 0, &["1", "2", "3", "4", "5", "6", "7"]);
        set_data(&mut obj, 0, 1, &["1", "abc", "3"]);
        set_data(&mut obj, 0, 2, &["1", "NaN", "3"]);
        let decoded = decode_rtstruct(&write_part10(obj).unwrap()).unwrap();
        assert_eq!(decoded.rois[0].contours.len(), 1);
        assert_eq!(decoded.rois[0].contours[0].points[0].z, 6.0);
        assert_eq!(
            decoded.notices,
            (0..3)
                .map(|index| RtNotice::MalformedContour { roi: 1, index })
                .collect::<Vec<_>>()
        );
        assert_eq!(decoded.rois[1], sample().rois[1]);
    }

    #[test]
    fn coordinates_beyond_a_kilometre_are_malformed() {
        let mut obj = rtstruct_object(&sample(), &context());
        set_data(&mut obj, 0, 0, &["1", "-1e7", "3"]);
        let decoded = decode_rtstruct(&write_part10(obj).unwrap()).unwrap();
        assert_eq!(decoded.rois[0].contours.len(), 1);
        assert_eq!(
            decoded.notices,
            vec![RtNotice::MalformedContour { roi: 1, index: 0 }]
        );
        // The bound itself passes.
        let mut obj = rtstruct_object(&sample(), &context());
        let far = [
            "-1e6", "-10", "0", "10", "-10", "0", "10", "10", "0", "-10", "10", "0",
        ];
        set_data(&mut obj, 0, 0, &far);
        let decoded = decode_rtstruct(&write_part10(obj).unwrap()).unwrap();
        assert!(decoded.notices.is_empty(), "{:?}", decoded.notices);
        assert_eq!(decoded.rois[0].contours[0].points[0].x, -1e6);
    }

    #[test]
    fn point_count_mismatch_keeps_the_read_points() {
        let mut obj = rtstruct_object(&sample(), &context());
        edit_contour(&mut obj, 0, 0, |c| {
            c.put(DataElement::new(
                tags::NUMBER_OF_CONTOUR_POINTS,
                VR::IS,
                PrimitiveValue::from("5"),
            ));
        });
        let rt = decode_rtstruct(&write_part10(obj).unwrap()).unwrap();
        assert_eq!(rt.rois[0].contours[0].points.len(), 4);
        assert_eq!(rt.notices, vec![RtNotice::PointCount { roi: 1, index: 0 }]);
    }

    #[test]
    fn roi_without_contour_sequence_is_kept_empty() {
        let mut rt = sample();
        rt.rois.push(Roi {
            number: 3,
            name: "Vide".into(),
            ..Roi::default()
        });
        let decoded = decode_rtstruct(&encode_rtstruct(&rt, &context()).unwrap()).unwrap();
        assert_eq!(decoded.rois[2].name, "Vide");
        assert!(decoded.rois[2].contours.is_empty());
        assert_eq!(decoded.notices, vec![RtNotice::MissingContours { roi: 3 }]);
    }

    #[test]
    fn contours_of_an_unknown_roi_are_reported() {
        let mut obj = rtstruct_object(&sample(), &context());
        let mut rois = obj.take_element(tags::ROI_CONTOUR_SEQUENCE).unwrap();
        rois.items_mut().unwrap()[1].put(DataElement::new(
            tags::REFERENCED_ROI_NUMBER,
            VR::IS,
            PrimitiveValue::from("42"),
        ));
        obj.put(rois);
        let rt = decode_rtstruct(&write_part10(obj).unwrap()).unwrap();
        assert!(rt.rois[1].contours.is_empty());
        assert!(rt.notices.contains(&RtNotice::OrphanContours { roi: 42 }));
        assert!(rt.notices.contains(&RtNotice::MissingContours { roi: 2 }));
    }

    #[test]
    fn truncated_part10_is_an_error_not_a_panic() {
        let bytes = encode_rtstruct(&sample(), &context()).unwrap();
        for len in (0..bytes.len()).step_by(97) {
            let _ = decode_rtstruct(&bytes[..len]);
        }
        assert!(decode_rtstruct(&bytes[..200]).is_err());
    }

    #[test]
    fn other_sop_class_is_refused() {
        let mut obj = rtstruct_object(&sample(), &context());
        obj.put(DataElement::new(
            tags::SOP_CLASS_UID,
            VR::UI,
            PrimitiveValue::from("1.2.840.10008.5.1.4.1.1.66.4"),
        ));
        assert_eq!(
            decode_rtstruct(&write_part10(obj).unwrap()),
            Err(RtStructError::NotRtStruct(
                "1.2.840.10008.5.1.4.1.1.66.4".into()
            ))
        );
    }

    #[test]
    fn without_contours_keeps_everything_else() {
        let rt = sample();
        let light = rt.without_contours();
        assert!(light.rois.iter().all(|r| r.contours.is_empty()));
        assert_eq!(light.rois[0].name, "GTV");
        assert_eq!(light.referenced_series, rt.referenced_series);
    }
}
