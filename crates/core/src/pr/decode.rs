//! Presentation state decoder: identity, references, window, shutters and layout.

use std::sync::Arc;

use dicom_core::{Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;
use thiserror::Error;

use super::{
    DisplayedArea, ImageSelector, LutShape, Notice, Palette, PixelRect, PrKind, PrVoi,
    PresentationState, Scoped, Shutter, ShutterColor, SizeMode, Spatial, graphics,
};
use crate::image::{ModalityLut, VoiFunction, VoiWindow};
use crate::sr::view::format_person;

/// Why a presentation state could not be read.
#[derive(Debug, Error, PartialEq)]
pub enum PrError {
    #[error("Lecture du DICOM impossible : {0}")]
    Read(String),
    #[error("Ce n'est pas un état de présentation (classe {0})")]
    NotPresentationState(String),
    #[error("L'état de présentation n'a pas d'identifiant d'instance")]
    MissingUid,
}

pub(super) fn text(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let value = obj.element(tag).ok()?.to_str().ok()?;
    Some(value.trim_end_matches(['\0', ' ']).to_string())
}

pub(super) fn items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
    obj.element(tag).ok().and_then(|e| e.items()).unwrap_or(&[])
}

pub(super) fn floats(obj: &InMemDicomObject, tag: Tag) -> Vec<f64> {
    obj.element(tag)
        .ok()
        .and_then(|e| e.to_multi_float64().ok())
        .unwrap_or_default()
}

pub(super) fn ints(obj: &InMemDicomObject, tag: Tag) -> Vec<i64> {
    obj.element(tag)
        .ok()
        .and_then(|e| e.to_multi_int::<i64>().ok())
        .unwrap_or_default()
}

fn images(seq: &[InMemDicomObject], series_uid: &str) -> Vec<ImageSelector> {
    seq.iter()
        .filter_map(|i| {
            Some(ImageSelector {
                series_uid: series_uid.to_string(),
                sop_uid: text(i, tags::REFERENCED_SOP_INSTANCE_UID)?,
                frames: ints(i, tags::REFERENCED_FRAME_NUMBER)
                    .into_iter()
                    .filter_map(|f| u32::try_from(f).ok())
                    .collect(),
            })
        })
        .collect()
}

/// Series of `sop_uid` among the state's references, empty if unknown.
fn series_for(references: &[ImageSelector], sop_uid: &str) -> String {
    references
        .iter()
        .find(|r| r.sop_uid == sop_uid)
        .map(|r| r.series_uid.clone())
        .unwrap_or_default()
}

/// Images listed in the `ReferencedImageSequence` of a scoped item.
pub(super) fn scope(item: &InMemDicomObject, references: &[ImageSelector]) -> Vec<ImageSelector> {
    let mut list = images(items(item, tags::REFERENCED_IMAGE_SEQUENCE), "");
    for i in &mut list {
        i.series_uid = series_for(references, &i.sop_uid);
    }
    list
}

/// A LUT sequence item as a linear window; the flag tells a decreasing table.
/// The entry count is unsigned whatever the VR (0 means 65536). The first
/// mapped value follows the VR: signed for SS; for US, a value above 32767
/// whose unsigned reading would run past 65535 is a signed value written as
/// US (64512 for −1024), any other such value is ambiguous and read as
/// unsigned, with a notice.
fn lut_window(item: &InMemDicomObject, notices: &mut Vec<Notice>) -> Option<(VoiWindow, bool)> {
    let descriptor = ints(item, tags::LUT_DESCRIPTOR);
    let data = ints(item, tags::LUT_DATA);
    let (&count, &first) = (descriptor.first()?, descriptor.get(1)?);
    let count = match count as u16 {
        0 => 65536,
        n => i64::from(n),
    };
    let unsigned = item
        .element(tags::LUT_DESCRIPTOR)
        .is_ok_and(|e| e.vr() == VR::US);
    let first = if unsigned && first > i64::from(i16::MAX) {
        if first + count > 65536 {
            i64::from(first as u16 as i16)
        } else {
            notices.push(Notice::AmbiguousLutStart);
            first
        }
    } else {
        first
    };
    let (&head, &tail) = (data.first()?, data.last()?);
    let window = VoiWindow {
        center: first as f64 + count as f64 / 2.0,
        width: count as f64,
        function: VoiFunction::Linear,
    };
    Some((window, tail < head))
}

fn window_of(item: &InMemDicomObject, notices: &mut Vec<Notice>) -> Option<VoiWindow> {
    let center = floats(item, tags::WINDOW_CENTER).first().copied();
    let width = floats(item, tags::WINDOW_WIDTH).first().copied();
    let (center, width) = match (center, width) {
        (None, None) => return None,
        (Some(c), Some(w)) if w > 0.0 => (c, w),
        _ => {
            notices.push(Notice::Malformed("SoftcopyVOILUTSequence".into()));
            return None;
        }
    };
    Some(VoiWindow {
        center,
        width,
        function: text(item, tags::VOILUT_FUNCTION)
            .map(|f| VoiFunction::parse(&f))
            .unwrap_or_default(),
    })
}

fn shutter(obj: &InMemDicomObject, notices: &mut Vec<Notice>) -> Shutter {
    let mut out = Shutter::default();
    let shapes: Vec<String> = obj
        .element(tags::SHUTTER_SHAPE)
        .ok()
        .and_then(|e| e.to_multi_str().ok())
        .map(|v| v.iter().map(|s| s.trim().to_ascii_uppercase()).collect())
        .unwrap_or_default();
    let edge = |tag| ints(obj, tag).first().map(|&v| v as f64);
    for shape in &shapes {
        match shape.as_str() {
            "RECTANGULAR" => {
                if let (Some(l), Some(r), Some(t), Some(b)) = (
                    edge(tags::SHUTTER_LEFT_VERTICAL_EDGE),
                    edge(tags::SHUTTER_RIGHT_VERTICAL_EDGE),
                    edge(tags::SHUTTER_UPPER_HORIZONTAL_EDGE),
                    edge(tags::SHUTTER_LOWER_HORIZONTAL_EDGE),
                ) {
                    out.rectangle = Some(PixelRect {
                        left: l - 1.0,
                        top: t - 1.0,
                        right: r,
                        bottom: b,
                    });
                } else {
                    notices.push(Notice::Malformed("ShutterRectangular".into()));
                }
            }
            "CIRCULAR" => {
                let centre = ints(obj, tags::CENTER_OF_CIRCULAR_SHUTTER);
                if let (&[row, col], Some(radius)) =
                    (centre.as_slice(), edge(tags::RADIUS_OF_CIRCULAR_SHUTTER))
                {
                    out.circle = Some(((col as f64 - 0.5, row as f64 - 0.5), radius));
                } else {
                    notices.push(Notice::Malformed("ShutterCircular".into()));
                }
            }
            "POLYGONAL" => {
                let vertices: Vec<(f64, f64)> = ints(obj, tags::VERTICES_OF_THE_POLYGONAL_SHUTTER)
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| (p[1] as f64 - 0.5, p[0] as f64 - 0.5))
                    .collect();
                if vertices.len() >= 3 {
                    out.polygon = Some(vertices);
                } else {
                    notices.push(Notice::Malformed("ShutterPolygonal".into()));
                }
            }
            "BITMAP" => {
                out.bitmap_group = obj
                    .element(tags::SHUTTER_OVERLAY_GROUP)
                    .ok()
                    .and_then(|e| e.to_int::<u16>().ok());
            }
            _ => {}
        }
    }
    let lab = ints(obj, tags::SHUTTER_PRESENTATION_COLOR_CIE_LAB_VALUE);
    out.color = if let [l, a, b] = lab.as_slice() {
        let mut c = |v: i64| {
            u16::try_from(v).unwrap_or_else(|_| {
                notices.push(Notice::Malformed("ShutterPresentationColor".into()));
                0
            })
        };
        ShutterColor::Lab([c(*l), c(*a), c(*b)])
    } else {
        ShutterColor::Grey(match ints(obj, tags::SHUTTER_PRESENTATION_VALUE).first() {
            None => 0,
            Some(&v) => u16::try_from(v).unwrap_or_else(|_| {
                notices.push(Notice::Malformed("ShutterPresentationValue".into()));
                0
            }),
        })
    };
    out
}

fn displayed_area(item: &InMemDicomObject, notices: &mut Vec<Notice>) -> Option<DisplayedArea> {
    // A corner out of i32 range is dropped (the displayed area is then not
    // applied) rather than truncated to a bogus pixel index.
    let corner = |tag| match ints(item, tag).as_slice() {
        &[col, row] => Some((i32::try_from(col).ok()?, i32::try_from(row).ok()?)),
        _ => None,
    };
    let top_left = corner(tags::DISPLAYED_AREA_TOP_LEFT_HAND_CORNER)?;
    let bottom_right = corner(tags::DISPLAYED_AREA_BOTTOM_RIGHT_HAND_CORNER)?;
    let size_mode = match text(item, tags::PRESENTATION_SIZE_MODE)
        .unwrap_or_default()
        .to_ascii_uppercase()
        .as_str()
    {
        "TRUE SIZE" => match floats(item, tags::PRESENTATION_PIXEL_SPACING).as_slice() {
            &[row, col] => SizeMode::TrueSize {
                spacing_mm: (row, col),
            },
            _ => {
                notices.push(Notice::Malformed("PresentationPixelSpacing".into()));
                SizeMode::ScaleToFit
            }
        },
        "MAGNIFY" => SizeMode::Magnify(
            floats(item, tags::PRESENTATION_PIXEL_MAGNIFICATION_RATIO)
                .first()
                .copied()
                .unwrap_or(1.0),
        ),
        _ => SizeMode::ScaleToFit,
    };
    let pixel_aspect = match ints(item, tags::PRESENTATION_PIXEL_ASPECT_RATIO).as_slice() {
        &[v, h] if h != 0 => Some(v as f64 / h as f64),
        _ => None,
    };
    Some(DisplayedArea {
        top_left,
        bottom_right,
        size_mode,
        pixel_aspect,
    })
}

/// Reads a presentation state from Part 10 bytes.
pub fn decode_pr(part10: &[u8]) -> Result<PresentationState, PrError> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_depth(body, crate::depth::MAX_SEQUENCE_DEPTH)
        .map_err(|e| PrError::Read(e.to_string()))?;
    let obj = dicom_object::from_reader(body).map_err(|e| PrError::Read(e.to_string()))?;
    let sop_class_uid = text(&obj, tags::SOP_CLASS_UID).unwrap_or_default();
    let kind = PrKind::of(&sop_class_uid)
        .ok_or_else(|| PrError::NotPresentationState(sop_class_uid.clone()))?;
    let sop_instance_uid = text(&obj, tags::SOP_INSTANCE_UID)
        .filter(|u| !u.is_empty())
        .ok_or(PrError::MissingUid)?;

    let mut references = Vec::new();
    for series in items(&obj, tags::REFERENCED_SERIES_SEQUENCE) {
        let series_uid = text(series, tags::SERIES_INSTANCE_UID).unwrap_or_default();
        references.extend(images(
            items(series, tags::REFERENCED_IMAGE_SEQUENCE),
            &series_uid,
        ));
    }

    let mut pr = PresentationState {
        sop_instance_uid,
        sop_class_uid,
        series_uid: text(&obj, tags::SERIES_INSTANCE_UID).unwrap_or_default(),
        kind,
        label: text(&obj, tags::CONTENT_LABEL).unwrap_or_default(),
        description: text(&obj, tags::CONTENT_DESCRIPTION).unwrap_or_default(),
        creation_date: text(&obj, tags::PRESENTATION_CREATION_DATE).unwrap_or_default(),
        creation_time: text(&obj, tags::PRESENTATION_CREATION_TIME).unwrap_or_default(),
        creator: format_person(&text(&obj, tags::CONTENT_CREATOR_NAME).unwrap_or_default()),
        instance_number: ints(&obj, tags::INSTANCE_NUMBER)
            .first()
            .and_then(|&n| i32::try_from(n).ok()),
        references,
        modality_lut: None,
        voi: Vec::new(),
        presentation_lut: LutShape::Identity,
        shutter: Shutter::default(),
        displayed_areas: Vec::new(),
        spatial: Spatial::default(),
        layers: Vec::new(),
        annotations: Vec::new(),
        overlays: Vec::new(),
        palette: None,
        notices: Vec::new(),
    };
    if !pr.kind.is_supported() {
        return Ok(pr);
    }

    // Modality LUT.
    if !items(&obj, tags::MODALITY_LUT_SEQUENCE).is_empty() {
        pr.notices.push(Notice::ApproximatedModalityLut);
    } else if let (Some(slope), Some(intercept)) = (
        floats(&obj, tags::RESCALE_SLOPE).first().copied(),
        floats(&obj, tags::RESCALE_INTERCEPT).first().copied(),
    ) {
        pr.modality_lut = Some(ModalityLut { slope, intercept });
    }

    // Presentation LUT: shape first, then a table replaces it.
    if let Some(shape) = text(&obj, tags::PRESENTATION_LUT_SHAPE)
        && shape.trim().eq_ignore_ascii_case("INVERSE")
    {
        pr.presentation_lut = LutShape::Inverse;
    }
    if let Some(item) = items(&obj, tags::PRESENTATION_LUT_SEQUENCE).first() {
        match lut_window(item, &mut pr.notices) {
            Some((_, decreasing)) => {
                pr.presentation_lut = if decreasing {
                    LutShape::Inverse
                } else {
                    LutShape::Identity
                };
                pr.notices.push(Notice::ApproximatedPresentationLut);
            }
            None => pr
                .notices
                .push(Notice::Malformed("PresentationLUTSequence".into())),
        }
    }

    // VOI: scoped items of the softcopy sequence, else a plain sequence.
    let softcopy = items(&obj, tags::SOFTCOPY_VOILUT_SEQUENCE);
    let voi_items: Vec<&InMemDicomObject> = if softcopy.is_empty() {
        vec![&*obj]
    } else {
        softcopy.iter().collect()
    };
    let mut table_inverts = false;
    for item in voi_items {
        let images = if softcopy.is_empty() {
            Vec::new()
        } else {
            scope(item, &pr.references)
        };
        if let Some(window) = window_of(item, &mut pr.notices) {
            pr.voi.push(Scoped {
                images,
                value: PrVoi::Window(window),
            });
        } else if let Some(table) = items(item, tags::VOILUT_SEQUENCE).first() {
            match lut_window(table, &mut pr.notices) {
                Some((window, decreasing)) => {
                    table_inverts |= decreasing;
                    pr.voi.push(Scoped {
                        images,
                        value: PrVoi::Table(window),
                    });
                    pr.notices.push(Notice::ApproximatedVoiTable);
                }
                None => pr
                    .notices
                    .push(Notice::Malformed("SoftcopyVOILUTSequence".into())),
            }
        }
    }
    if table_inverts {
        pr.presentation_lut = match pr.presentation_lut {
            LutShape::Identity => LutShape::Inverse,
            LutShape::Inverse => LutShape::Identity,
        };
    }

    pr.shutter = shutter(&obj, &mut pr.notices);

    graphics::read(&obj, &mut pr);

    for item in items(&obj, tags::DISPLAYED_AREA_SELECTION_SEQUENCE) {
        match displayed_area(item, &mut pr.notices) {
            Some(area) => pr.displayed_areas.push(Scoped {
                images: scope(item, &pr.references),
                value: area,
            }),
            None => pr
                .notices
                .push(Notice::Malformed("DisplayedAreaSelectionSequence".into())),
        }
    }

    let rotation = ints(&obj, tags::IMAGE_ROTATION)
        .first()
        .copied()
        .unwrap_or(0);
    pr.spatial.rotation = match rotation.rem_euclid(360) {
        r @ (0 | 90 | 180 | 270) => r as u16,
        _ => {
            pr.notices.push(Notice::Malformed("ImageRotation".into()));
            0
        }
    };
    pr.spatial.flip =
        text(&obj, tags::IMAGE_HORIZONTAL_FLIP).is_some_and(|f| f.trim().eq_ignore_ascii_case("Y"));

    if pr.kind == PrKind::XaXrf && !items(&obj, tags::MASK_SUBTRACTION_SEQUENCE).is_empty() {
        pr.notices.push(Notice::XaMaskIgnored);
    }
    if pr.kind == PrKind::PseudoColor {
        match Palette::from_dataset(&obj) {
            Ok(palette) => pr.palette = palette.map(Arc::new),
            Err(notice) => pr.notices.push(notice),
        }
    }
    if obj.element(tags::ICC_PROFILE).is_ok() {
        pr.notices.push(Notice::IccProfileIgnored);
    }
    Ok(pr)
}

#[cfg(test)]
mod tests {
    use super::super::{GraphicKind, Justification, Units};
    use super::*;
    use crate::seg::encode::{decimals, item, lo, sequence, shorts, text as txt};
    use dicom_core::value::PrimitiveValue;
    use dicom_core::{DataElement, VR};
    use dicom_dictionary_std::uids;

    type El = DataElement<InMemDicomObject>;

    fn cs(tag: Tag, v: &str) -> El {
        txt(tag, VR::CS, v)
    }
    fn ui(tag: Tag, v: &str) -> El {
        txt(tag, VR::UI, v)
    }
    fn ints_el(tag: Tag, vr: VR, v: &[&str]) -> El {
        let value = match vr {
            VR::US => PrimitiveValue::U16(v.iter().map(|s| s.parse().unwrap()).collect()),
            VR::SS => PrimitiveValue::I16(v.iter().map(|s| s.parse().unwrap()).collect()),
            VR::SL => PrimitiveValue::I32(v.iter().map(|s| s.parse().unwrap()).collect()),
            _ => PrimitiveValue::Strs(v.iter().map(|s| s.to_string()).collect()),
        };
        DataElement::new(tag, vr, value)
    }
    fn image(sop: &str, frames: &[&str]) -> InMemDicomObject {
        let mut e = vec![
            ui(tags::REFERENCED_SOP_CLASS_UID, uids::CT_IMAGE_STORAGE),
            ui(tags::REFERENCED_SOP_INSTANCE_UID, sop),
        ];
        if !frames.is_empty() {
            e.push(ints_el(tags::REFERENCED_FRAME_NUMBER, VR::IS, frames));
        }
        item(e)
    }
    fn series_ref() -> El {
        sequence(
            tags::REFERENCED_SERIES_SEQUENCE,
            vec![item([
                ui(tags::SERIES_INSTANCE_UID, "1.2.51"),
                sequence(
                    tags::REFERENCED_IMAGE_SEQUENCE,
                    vec![image("1.2.61", &[]), image("1.2.62", &["2", "4"])],
                ),
            ])],
        )
    }

    fn build(class: &str, extra: Vec<El>) -> Vec<u8> {
        let mut all = vec![
            ui(tags::SOP_CLASS_UID, class),
            ui(tags::SOP_INSTANCE_UID, "1.2.90"),
            ui(tags::SERIES_INSTANCE_UID, "1.2.91"),
            cs(tags::MODALITY, "PR"),
        ];
        all.extend(extra);
        let file = InMemDicomObject::from_element_iter(all)
            .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
            .unwrap();
        let mut out = Vec::new();
        file.write_all(&mut out).unwrap();
        out
    }
    fn gsps(extra: Vec<El>) -> PresentationState {
        decode_pr(&build(super::super::GSPS_SOP_CLASS, extra)).unwrap()
    }
    fn lut(desc: &[&str], data: &[u16]) -> InMemDicomObject {
        item([
            ints_el(tags::LUT_DESCRIPTOR, VR::SS, desc),
            shorts(tags::LUT_DATA, data),
        ])
    }

    #[test]
    fn identity_and_references_are_read() {
        let pr = gsps(vec![
            lo(tags::CONTENT_LABEL, "NODULE"),
            lo(tags::CONTENT_DESCRIPTION, "Un nodule"),
            txt(tags::PRESENTATION_CREATION_DATE, VR::DA, "20261103"),
            txt(tags::PRESENTATION_CREATION_TIME, VR::TM, "101500"),
            txt(tags::CONTENT_CREATOR_NAME, VR::PN, "Martin^Jean"),
            ints_el(tags::INSTANCE_NUMBER, VR::IS, &["3"]),
            series_ref(),
        ]);
        assert_eq!(pr.kind, PrKind::Grayscale);
        assert_eq!(pr.label, "NODULE");
        assert_eq!(pr.description, "Un nodule");
        assert_eq!(pr.creation_date, "20261103");
        assert_eq!(pr.creator, "Jean Martin");
        assert_eq!(pr.instance_number, Some(3));
        assert_eq!(pr.series_uid, "1.2.91");
        assert_eq!(pr.references.len(), 2);
        assert_eq!(pr.references[0].series_uid, "1.2.51");
        assert_eq!(pr.references[1].frames, vec![2, 4]);
        assert!(pr.references[1].matches("1.2.62", 4));
        assert!(!pr.references[1].matches("1.2.62", 3));
    }

    fn window(c: &str, w: &str) -> Vec<El> {
        vec![
            ints_el(tags::WINDOW_CENTER, VR::DS, &[c]),
            ints_el(tags::WINDOW_WIDTH, VR::DS, &[w]),
        ]
    }

    #[test]
    fn scoped_voi_and_inverse_shape_are_read() {
        let mut first = window("-600", "1500");
        first.push(sequence(
            tags::REFERENCED_IMAGE_SEQUENCE,
            vec![image("1.2.61", &[]), image("1.2.62", &[])],
        ));
        let mut second = window("40", "400");
        second.push(cs(tags::VOILUT_FUNCTION, "LINEAR_EXACT"));
        let pr = gsps(vec![
            series_ref(),
            sequence(
                tags::SOFTCOPY_VOILUT_SEQUENCE,
                vec![item(first), item(second)],
            ),
            cs(tags::PRESENTATION_LUT_SHAPE, "INVERSE"),
        ]);
        assert_eq!(pr.presentation_lut, LutShape::Inverse);
        assert_eq!(pr.voi.len(), 2);
        assert_eq!(pr.voi[0].images.len(), 2);
        assert_eq!(pr.voi[0].images[0].series_uid, "1.2.51");
        assert_eq!(pr.voi[0].value.window().center, -600.0);
        assert_eq!(pr.voi[0].value.window().width, 1500.0);
        assert!(pr.voi[0].applies_to("1.2.61", 1));
        assert!(!pr.voi[0].applies_to("1.2.69", 1));
        assert!(pr.voi[1].images.is_empty());
        assert!(pr.voi[1].applies_to("1.2.69", 1));
        assert_eq!(pr.voi[1].value.window().function, VoiFunction::LinearExact);
    }

    #[test]
    fn voi_table_is_approximated_with_a_notice() {
        let one = |data: &[u16]| {
            gsps(vec![sequence(
                tags::SOFTCOPY_VOILUT_SEQUENCE,
                vec![item([sequence(
                    tags::VOILUT_SEQUENCE,
                    vec![lut(&["4", "-100", "16"], data)],
                )])],
            )])
        };
        let pr = one(&[0, 100, 200, 300]);
        let expected = VoiWindow {
            center: -98.0,
            width: 4.0,
            function: VoiFunction::Linear,
        };
        assert_eq!(pr.voi[0].value, PrVoi::Table(expected));
        assert_eq!(pr.presentation_lut, LutShape::Identity);
        assert!(pr.notices.contains(&Notice::ApproximatedVoiTable));
        let pr = one(&[300, 200, 100, 0]);
        assert_eq!(pr.voi[0].value, PrVoi::Table(expected));
        assert_eq!(pr.presentation_lut, LutShape::Inverse);
    }

    #[test]
    fn lut_descriptor_values_are_read_per_vr() {
        let table = |vr: VR, desc: &[&str]| {
            gsps(vec![sequence(
                tags::SOFTCOPY_VOILUT_SEQUENCE,
                vec![item([sequence(
                    tags::VOILUT_SEQUENCE,
                    vec![item([
                        ints_el(tags::LUT_DESCRIPTOR, vr, desc),
                        shorts(tags::LUT_DATA, &[0, 1]),
                    ])],
                )])],
            )])
        };
        let window = |pr: &PresentationState| pr.voi[0].value.window();
        // SS: −1 entries is 65535; 0 is 65536.
        let pr = table(VR::SS, &["-1", "-1024", "16"]);
        assert_eq!(
            (window(&pr).width, window(&pr).center),
            (65535.0, -1024.0 + 32767.5)
        );
        let pr = table(VR::SS, &["0", "0", "16"]);
        assert_eq!(window(&pr).width, 65536.0);
        // US 64512 with 4096 entries cannot be unsigned (past 65535): −1024.
        let pr = table(VR::US, &["4096", "64512", "16"]);
        assert_eq!((window(&pr).center, window(&pr).width), (1024.0, 4096.0));
        assert!(!pr.notices.contains(&Notice::AmbiguousLutStart));
        // US 40000 with 256 entries could be either: unsigned, with a notice.
        let pr = table(VR::US, &["256", "40000", "16"]);
        assert_eq!(window(&pr).center, 40128.0);
        assert!(pr.notices.contains(&Notice::AmbiguousLutStart));
        // US below 32768: plain.
        let pr = table(VR::US, &["256", "100", "16"]);
        assert_eq!(window(&pr).center, 228.0);
        assert!(!pr.notices.contains(&Notice::AmbiguousLutStart));
    }

    #[test]
    fn shutters_are_converted_to_continuous_columns_and_rows() {
        let pr = gsps(vec![
            cs(tags::SHUTTER_SHAPE, "RECTANGULAR\\CIRCULAR\\POLYGONAL"),
            ints_el(tags::SHUTTER_LEFT_VERTICAL_EDGE, VR::IS, &["33"]),
            ints_el(tags::SHUTTER_RIGHT_VERTICAL_EDGE, VR::IS, &["224"]),
            ints_el(tags::SHUTTER_UPPER_HORIZONTAL_EDGE, VR::IS, &["40"]),
            ints_el(tags::SHUTTER_LOWER_HORIZONTAL_EDGE, VR::IS, &["200"]),
            ints_el(tags::CENTER_OF_CIRCULAR_SHUTTER, VR::IS, &["100", "120"]),
            ints_el(tags::RADIUS_OF_CIRCULAR_SHUTTER, VR::IS, &["50"]),
            ints_el(
                tags::VERTICES_OF_THE_POLYGONAL_SHUTTER,
                VR::IS,
                &["10", "20", "30", "40", "50", "60"],
            ),
        ]);
        assert!(!pr.shutter.is_empty());
        assert_eq!(
            pr.shutter.rectangle,
            Some(PixelRect {
                left: 32.0,
                top: 39.0,
                right: 224.0,
                bottom: 200.0
            })
        );
        assert_eq!(pr.shutter.circle, Some(((119.5, 99.5), 50.0)));
        assert_eq!(
            pr.shutter.polygon,
            Some(vec![(19.5, 9.5), (39.5, 29.5), (59.5, 49.5)])
        );
        assert_eq!(pr.shutter.color, ShutterColor::Grey(0));
    }

    #[test]
    fn shutter_lab_colour_wins_over_grey() {
        let pr = gsps(vec![
            cs(tags::SHUTTER_SHAPE, "CIRCULAR"),
            ints_el(tags::CENTER_OF_CIRCULAR_SHUTTER, VR::IS, &["1", "1"]),
            ints_el(tags::RADIUS_OF_CIRCULAR_SHUTTER, VR::IS, &["5"]),
            shorts(tags::SHUTTER_PRESENTATION_VALUE, &[65535]),
            shorts(
                tags::SHUTTER_PRESENTATION_COLOR_CIE_LAB_VALUE,
                &[100, 32768, 32768],
            ),
        ]);
        assert_eq!(pr.shutter.color, ShutterColor::Lab([100, 32768, 32768]));
        let grey = gsps(vec![shorts(tags::SHUTTER_PRESENTATION_VALUE, &[65535])]);
        assert!(grey.shutter.is_empty());
        assert_eq!(grey.shutter.color, ShutterColor::Grey(65535));
    }

    fn area(mode: &str, extra: Vec<El>) -> InMemDicomObject {
        let mut e = vec![
            ints_el(
                tags::DISPLAYED_AREA_TOP_LEFT_HAND_CORNER,
                VR::SL,
                &["99", "99"],
            ),
            ints_el(
                tags::DISPLAYED_AREA_BOTTOM_RIGHT_HAND_CORNER,
                VR::SL,
                &["158", "158"],
            ),
            cs(tags::PRESENTATION_SIZE_MODE, mode),
        ];
        e.extend(extra);
        item(e)
    }

    #[test]
    fn an_out_of_range_displayed_area_corner_is_dropped() {
        let mut notices = Vec::new();
        // A corner beyond i32 would truncate to a bogus pixel index: skipped.
        let huge = InMemDicomObject::from_element_iter([
            ints_el(
                tags::DISPLAYED_AREA_TOP_LEFT_HAND_CORNER,
                VR::IS,
                &["1", "1"],
            ),
            ints_el(
                tags::DISPLAYED_AREA_BOTTOM_RIGHT_HAND_CORNER,
                VR::IS,
                &["99999999999", "100"],
            ),
        ]);
        assert!(displayed_area(&huge, &mut notices).is_none());
        // A corner in range is read.
        let ok = InMemDicomObject::from_element_iter([
            ints_el(
                tags::DISPLAYED_AREA_TOP_LEFT_HAND_CORNER,
                VR::IS,
                &["1", "1"],
            ),
            ints_el(
                tags::DISPLAYED_AREA_BOTTOM_RIGHT_HAND_CORNER,
                VR::IS,
                &["100", "100"],
            ),
        ]);
        assert!(displayed_area(&ok, &mut notices).is_some());
    }

    #[test]
    fn spatial_and_displayed_area_are_read() {
        let pr = gsps(vec![
            ints_el(tags::IMAGE_ROTATION, VR::US, &["90"]),
            cs(tags::IMAGE_HORIZONTAL_FLIP, "Y"),
            sequence(
                tags::DISPLAYED_AREA_SELECTION_SEQUENCE,
                vec![
                    area(
                        "SCALE TO FIT",
                        vec![ints_el(
                            tags::PRESENTATION_PIXEL_ASPECT_RATIO,
                            VR::IS,
                            &["1", "1"],
                        )],
                    ),
                    area(
                        "MAGNIFY",
                        vec![decimals(
                            tags::PRESENTATION_PIXEL_MAGNIFICATION_RATIO,
                            &[2.0],
                        )],
                    ),
                    area(
                        "TRUE SIZE",
                        vec![decimals(tags::PRESENTATION_PIXEL_SPACING, &[0.5, 0.5])],
                    ),
                ],
            ),
        ]);
        assert_eq!(
            pr.spatial,
            Spatial {
                rotation: 90,
                flip: true
            }
        );
        assert_eq!(pr.displayed_areas.len(), 3);
        let a = pr.displayed_areas[0].value;
        assert_eq!(a.top_left, (99, 99));
        assert_eq!(a.bottom_right, (158, 158));
        assert_eq!(a.size_mode, SizeMode::ScaleToFit);
        assert_eq!(a.pixel_aspect, Some(1.0));
        assert_eq!(
            pr.displayed_areas[1].value.size_mode,
            SizeMode::Magnify(2.0)
        );
        assert_eq!(
            pr.displayed_areas[2].value.size_mode,
            SizeMode::TrueSize {
                spacing_mm: (0.5, 0.5)
            }
        );
    }

    #[test]
    fn rotation_of_45_degrees_becomes_a_notice() {
        let pr = gsps(vec![ints_el(tags::IMAGE_ROTATION, VR::US, &["45"])]);
        assert_eq!(pr.spatial.rotation, 0);
        assert!(matches!(pr.notices.as_slice(), [Notice::Malformed(_)]));
    }

    #[test]
    fn unsupported_class_keeps_identity_and_references_only() {
        let bytes = build(
            super::super::BLENDING_PS_SOP_CLASS,
            vec![
                lo(tags::CONTENT_LABEL, "MIX"),
                series_ref(),
                sequence(tags::SOFTCOPY_VOILUT_SEQUENCE, vec![item(window("1", "2"))]),
            ],
        );
        let pr = decode_pr(&bytes).unwrap();
        assert!(matches!(pr.kind, PrKind::Unsupported(_)));
        assert!(!pr.kind.is_supported());
        assert_eq!(pr.label, "MIX");
        assert_eq!(pr.references.len(), 2);
        assert!(pr.voi.is_empty());
    }

    #[test]
    fn not_a_presentation_state_is_an_error() {
        let bytes = build(uids::CT_IMAGE_STORAGE, vec![]);
        assert!(matches!(
            decode_pr(&bytes),
            Err(PrError::NotPresentationState(_))
        ));
        assert_eq!(PrKind::of(uids::CT_IMAGE_STORAGE), None);
    }

    #[test]
    fn truncated_part10_is_an_error_not_a_panic() {
        let bytes = build(super::super::GSPS_SOP_CLASS, vec![series_ref()]);
        let cut = &bytes[..bytes.len() / 2];
        assert!(matches!(decode_pr(cut), Err(PrError::Read(_))));
    }

    #[test]
    fn malformed_elements_become_notices() {
        let pr = gsps(vec![
            cs(tags::SHUTTER_SHAPE, "RECTANGULAR"),
            ints_el(tags::SHUTTER_LEFT_VERTICAL_EDGE, VR::IS, &["33"]),
            sequence(
                tags::SOFTCOPY_VOILUT_SEQUENCE,
                vec![item(vec![ints_el(tags::WINDOW_CENTER, VR::DS, &["40"])])],
            ),
            sequence(
                tags::DISPLAYED_AREA_SELECTION_SEQUENCE,
                vec![area("TRUE SIZE", vec![])],
            ),
        ]);
        assert!(pr.shutter.rectangle.is_none());
        assert!(pr.voi.is_empty());
        assert_eq!(pr.displayed_areas[0].value.size_mode, SizeMode::ScaleToFit);
        for name in [
            "ShutterRectangular",
            "SoftcopyVOILUTSequence",
            "PresentationPixelSpacing",
        ] {
            assert!(
                pr.notices.contains(&Notice::Malformed(name.into())),
                "{name}: {:?}",
                pr.notices
            );
        }
    }

    #[test]
    fn pr_modality_lut_is_kept() {
        let pr = gsps(vec![
            ints_el(tags::RESCALE_SLOPE, VR::DS, &["2"]),
            ints_el(tags::RESCALE_INTERCEPT, VR::DS, &["-1000"]),
        ]);
        assert_eq!(
            pr.modality_lut,
            Some(ModalityLut {
                slope: 2.0,
                intercept: -1000.0
            })
        );
    }

    fn floats_el(tag: Tag, v: &[f32]) -> El {
        DataElement::new(
            tag,
            VR::FL,
            PrimitiveValue::F32(v.iter().copied().collect()),
        )
    }
    fn lab_el(tag: Tag, v: [u16; 3]) -> El {
        shorts(tag, &v)
    }
    fn near(a: Option<[u8; 3]>, b: [u8; 3]) -> bool {
        a.is_some_and(|a| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 2))
    }
    fn graphic_item(
        kind: &str,
        units: &str,
        data: &[f32],
        declared: &str,
        extra: Vec<El>,
    ) -> InMemDicomObject {
        let mut e = vec![
            cs(tags::GRAPHIC_ANNOTATION_UNITS, units),
            ints_el(tags::NUMBER_OF_GRAPHIC_POINTS, VR::US, &[declared]),
            floats_el(tags::GRAPHIC_DATA, data),
            cs(tags::GRAPHIC_TYPE, kind),
        ];
        e.extend(extra);
        item(e)
    }
    fn annotation(
        layer: &str,
        graphics: Vec<InMemDicomObject>,
        texts: Vec<InMemDicomObject>,
    ) -> InMemDicomObject {
        let mut e = vec![
            sequence(tags::REFERENCED_IMAGE_SEQUENCE, vec![image("1.2.61", &[])]),
            cs(tags::GRAPHIC_LAYER, layer),
        ];
        if !graphics.is_empty() {
            e.push(sequence(tags::GRAPHIC_OBJECT_SEQUENCE, graphics));
        }
        if !texts.is_empty() {
            e.push(sequence(tags::TEXT_OBJECT_SEQUENCE, texts));
        }
        item(e)
    }
    fn annotated(items: Vec<InMemDicomObject>) -> PresentationState {
        gsps(vec![
            series_ref(),
            sequence(tags::GRAPHIC_ANNOTATION_SEQUENCE, items),
        ])
    }

    #[test]
    fn layers_keep_order_and_colour() {
        let pr = gsps(vec![sequence(
            tags::GRAPHIC_LAYER_SEQUENCE,
            vec![
                item([
                    cs(tags::GRAPHIC_LAYER, "TEXTE"),
                    ints_el(tags::GRAPHIC_LAYER_ORDER, VR::IS, &["2"]),
                    lab_el(
                        tags::GRAPHIC_LAYER_RECOMMENDED_DISPLAY_CIE_LAB_VALUE,
                        crate::seg::color::srgb_to_dicom_lab([0, 255, 0]),
                    ),
                ]),
                item([
                    cs(tags::GRAPHIC_LAYER, "MESURES"),
                    ints_el(tags::GRAPHIC_LAYER_ORDER, VR::IS, &["1"]),
                    lo(tags::GRAPHIC_LAYER_DESCRIPTION, "Mesures"),
                    shorts(
                        tags::GRAPHIC_LAYER_RECOMMENDED_DISPLAY_GRAYSCALE_VALUE,
                        &[65535],
                    ),
                ]),
            ],
        )]);
        assert_eq!(pr.layers.len(), 2);
        assert_eq!(pr.layers[0].name, "MESURES");
        assert_eq!(pr.layers[0].description, "Mesures");
        assert_eq!(pr.layers[0].colour, Some([255, 255, 255]));
        assert_eq!(pr.layers[1].name, "TEXTE");
        assert!(
            near(pr.layers[1].colour, [0, 255, 0]),
            "{:?}",
            pr.layers[1].colour
        );
    }

    #[test]
    fn graphic_objects_of_every_type_are_read() {
        let pr = annotated(vec![annotation(
            "MESURES",
            vec![
                graphic_item("POINT", "PIXEL", &[10.0, 20.0], "1", vec![]),
                graphic_item(
                    "POLYLINE",
                    "PIXEL",
                    &[0.0, 0.0, 8.0, 0.0, 8.0, 8.0, 0.0, 0.0],
                    "4",
                    vec![cs(tags::GRAPHIC_FILLED, "Y")],
                ),
                graphic_item(
                    "INTERPOLATED",
                    "PIXEL",
                    &[1.0, 2.0, 3.0, 4.0, 5.0, 2.0],
                    "3",
                    vec![],
                ),
                graphic_item("CIRCLE", "DISPLAY", &[0.5, 0.5, 0.5, 0.75], "2", vec![]),
                graphic_item(
                    "ELLIPSE",
                    "PIXEL",
                    &[0.0, 5.0, 10.0, 5.0, 5.0, 0.0, 5.0, 10.0],
                    "4",
                    vec![],
                ),
            ],
            vec![],
        )]);
        assert_eq!(pr.annotations.len(), 1);
        let scoped = &pr.annotations[0];
        assert_eq!(scoped.images[0].sop_uid, "1.2.61");
        assert_eq!(scoped.images[0].series_uid, "1.2.51");
        assert!(scoped.applies_to("1.2.61", 1) && !scoped.applies_to("1.2.62", 1));
        let a = &scoped.value;
        assert_eq!(a.layer, "MESURES");
        assert_eq!(a.graphics.len(), 5, "{:?}", pr.notices);
        assert_eq!(a.graphics[0].kind, GraphicKind::Point);
        assert_eq!(a.graphics[0].points, vec![(10.0, 20.0)]);
        assert_eq!(a.graphics[1].kind, GraphicKind::Polyline);
        assert_eq!(a.graphics[1].points.len(), 4);
        assert_eq!(a.graphics[1].points[1], (8.0, 0.0));
        assert!(a.graphics[1].filled && !a.graphics[0].filled);
        assert_eq!(a.graphics[2].kind, GraphicKind::Interpolated);
        assert_eq!(a.graphics[3].kind, GraphicKind::Circle);
        assert_eq!(a.graphics[3].units, Units::Display);
        assert_eq!(a.graphics[4].kind, GraphicKind::Ellipse);
        assert_eq!(a.graphics[4].points.len(), 4);
        assert_eq!(a.graphics[4].units, Units::Pixel);
        assert!(pr.notices.is_empty());
    }

    #[test]
    fn point_count_mismatch_skips_the_object_with_a_notice() {
        let pr = annotated(vec![annotation(
            "MESURES",
            vec![graphic_item(
                "POLYLINE",
                "PIXEL",
                &[0.0, 0.0, 1.0, 1.0],
                "3",
                vec![],
            )],
            vec![],
        )]);
        assert!(pr.annotations[0].value.graphics.is_empty());
        assert_eq!(
            pr.notices,
            vec![Notice::Malformed("GraphicObjectSequence".into())]
        );
    }

    #[test]
    fn text_objects_keep_box_anchor_and_justification() {
        let anchored = item([
            txt(tags::UNFORMATTED_TEXT_VALUE, VR::ST, "Nodule"),
            cs(tags::BOUNDING_BOX_ANNOTATION_UNITS, "PIXEL"),
            floats_el(tags::BOUNDING_BOX_TOP_LEFT_HAND_CORNER, &[100.0, 80.0]),
            floats_el(tags::BOUNDING_BOX_BOTTOM_RIGHT_HAND_CORNER, &[156.0, 95.0]),
            cs(tags::BOUNDING_BOX_TEXT_HORIZONTAL_JUSTIFICATION, "CENTER"),
            cs(tags::ANCHOR_POINT_ANNOTATION_UNITS, "PIXEL"),
            floats_el(tags::ANCHOR_POINT, &[128.0, 98.0]),
            cs(tags::ANCHOR_POINT_VISIBILITY, "Y"),
        ]);
        let boxed = item([
            txt(tags::UNFORMATTED_TEXT_VALUE, VR::ST, "Note"),
            cs(tags::BOUNDING_BOX_ANNOTATION_UNITS, "DISPLAY"),
            floats_el(tags::BOUNDING_BOX_TOP_LEFT_HAND_CORNER, &[0.02, 0.02]),
            floats_el(tags::BOUNDING_BOX_BOTTOM_RIGHT_HAND_CORNER, &[0.4, 0.1]),
        ]);
        let pr = annotated(vec![annotation("TEXTE", vec![], vec![anchored, boxed])]);
        let texts = &pr.annotations[0].value.texts;
        assert_eq!(texts.len(), 2, "{:?}", pr.notices);
        assert_eq!(texts[0].text, "Nodule");
        assert_eq!(
            texts[0].bounding_box,
            Some((Units::Pixel, (100.0, 80.0), (156.0, 95.0)))
        );
        assert_eq!(texts[0].justification, Justification::Center);
        assert_eq!(texts[0].anchor, Some((Units::Pixel, (128.0, 98.0), true)));
        assert_eq!(texts[1].justification, Justification::Left);
        assert_eq!(texts[1].anchor, None);
        let (units, tl, br) = texts[1].bounding_box.unwrap();
        assert_eq!(units, Units::Display);
        assert!((tl.0 - 0.02).abs() < 1e-6 && (br.1 - 0.1).abs() < 1e-6);
    }

    #[test]
    fn line_text_and_fill_styles_are_read() {
        let green = crate::seg::color::srgb_to_dicom_lab([0, 255, 0]);
        let graphic = graphic_item(
            "POLYLINE",
            "PIXEL",
            &[0.0, 0.0, 5.0, 5.0],
            "2",
            vec![
                sequence(
                    tags::LINE_STYLE_SEQUENCE,
                    vec![item([
                        lab_el(tags::PATTERN_ON_COLOR_CIE_LAB_VALUE, green),
                        floats_el(tags::LINE_THICKNESS, &[2.0]),
                        cs(tags::LINE_DASHING_STYLE, "DASHED"),
                    ])],
                ),
                sequence(
                    tags::FILL_STYLE_SEQUENCE,
                    vec![item([floats_el(tags::PATTERN_ON_OPACITY, &[0.5])])],
                ),
            ],
        );
        let text = item([
            txt(tags::UNFORMATTED_TEXT_VALUE, VR::ST, "T"),
            cs(tags::ANCHOR_POINT_ANNOTATION_UNITS, "PIXEL"),
            floats_el(tags::ANCHOR_POINT, &[1.0, 2.0]),
            sequence(
                tags::TEXT_STYLE_SEQUENCE,
                vec![item([lab_el(tags::TEXT_COLOR_CIE_LAB_VALUE, green)])],
            ),
        ]);
        let pr = annotated(vec![annotation("L", vec![graphic], vec![text])]);
        let a = &pr.annotations[0].value;
        let line = a.graphics[0].line.unwrap();
        assert!(near(line.colour, [0, 255, 0]));
        assert_eq!(line.thickness, Some(2.0));
        assert!(line.dashed);
        let fill = a.graphics[0].fill.unwrap();
        assert_eq!(fill.opacity, Some(0.5));
        assert_eq!(fill.colour, None);
        assert!(near(a.texts[0].colour, [0, 255, 0]));
        assert_eq!(a.texts[0].anchor, Some((Units::Pixel, (1.0, 2.0), false)));
    }

    #[test]
    fn compound_and_matrix_objects_are_counted_not_drawn() {
        let mut with_compound = annotation(
            "L",
            vec![graphic_item("POINT", "MATRIX", &[1.0, 1.0], "1", vec![])],
            vec![],
        );
        with_compound.put(sequence(
            tags::COMPOUND_GRAPHIC_SEQUENCE,
            vec![item([cs(tags::COMPOUND_GRAPHIC_TYPE, "MULTILINE")])],
        ));
        let pr = annotated(vec![with_compound]);
        assert!(pr.annotations[0].value.graphics.is_empty());
        assert!(pr.notices.contains(&Notice::CompoundGraphics(1)));
        assert!(pr.notices.contains(&Notice::MatrixUnits(1)));
        assert_eq!(pr.notices.len(), 2);
    }

    fn overlay_elements(group: u16, data: Vec<u8>, layer: &str) -> Vec<El> {
        let t = |e| Tag(group, e);
        vec![
            DataElement::new(t(0x0010), VR::US, PrimitiveValue::from(16u16)),
            DataElement::new(t(0x0011), VR::US, PrimitiveValue::from(16u16)),
            DataElement::new(t(0x0050), VR::SS, PrimitiveValue::I16([121, 121].into())),
            DataElement::new(t(0x0100), VR::US, PrimitiveValue::from(1u16)),
            DataElement::new(t(0x3000), VR::OB, PrimitiveValue::U8(data.into())),
            txt(t(0x1001), VR::CS, layer),
            txt(t(0x1500), VR::LO, "Repère"),
        ]
    }

    #[test]
    fn overlay_in_the_pr_is_unpacked_and_bound_to_its_layer() {
        // Alternating bits, least significant first: pixel 0 is set, pixel 1 is not.
        let pr = gsps(overlay_elements(0x6000, vec![0b0101_0101; 32], "MESURES"));
        assert_eq!(pr.overlays.len(), 1, "{:?}", pr.notices);
        let o = &pr.overlays[0];
        assert_eq!(
            (o.group, o.rows, o.cols, o.origin),
            (0x6000, 16, 16, (121, 121))
        );
        assert_eq!(o.bits.len(), 256);
        assert_eq!((o.bits[0], o.bits[1], o.bits[2]), (1, 0, 1));
        assert_eq!(o.layer.as_deref(), Some("MESURES"));
        assert_eq!(o.label, "Repère");
        assert!(pr.notices.is_empty());
    }

    #[test]
    fn short_overlay_data_is_malformed() {
        let pr = gsps(overlay_elements(0x6000, vec![0; 10], "L"));
        assert!(pr.overlays.is_empty());
        assert_eq!(pr.notices, vec![Notice::Malformed("OverlayData".into())]);
    }

    #[test]
    fn oversized_overlay_is_malformed_not_allocated() {
        // 65535 × 65535 bits would expand to 4 GiB of bytes.
        let mut elements = overlay_elements(0x6000, vec![0xFF; 32], "L");
        let huge = |e| DataElement::new(Tag(0x6000, e), VR::US, PrimitiveValue::from(65535u16));
        elements[0] = huge(0x0010);
        elements[1] = huge(0x0011);
        let pr = gsps(elements);
        assert!(pr.overlays.is_empty());
        assert_eq!(pr.notices, vec![Notice::Malformed("OverlayRows".into())]);
    }

    #[test]
    fn activated_image_overlay_is_a_notice() {
        let pr = gsps(vec![txt(Tag(0x6002, 0x1001), VR::CS, "MESURES")]);
        assert!(pr.overlays.is_empty());
        assert_eq!(pr.notices, vec![Notice::ImageOverlays(vec![0x6002])]);
    }
}
