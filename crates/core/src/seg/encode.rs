//! DICOM Segmentation encoder (BINARY and FRACTIONAL, one or several layers), PS3.3 A.51.

use dicom_core::value::{DataSetSequence, PrimitiveValue};
use dicom_core::{DataElement, Tag, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::InMemDicomObject;

use crate::geometry::ImagePlane;
use crate::seg::color::srgb_to_dicom_lab;
use crate::seg::model::{AlgorithmType, Code, Labelmap, SegLayerRef, Segment, SegmentationType};
use crate::stack::ImageStack;
use crate::study::InstanceMeta;
use crate::uid::generate_uid;

/// Why a segmentation cannot be encoded or decoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SegError {
    #[error("la segmentation est vide")]
    Empty,
    #[error("non pris en charge : {0}")]
    Unsupported(String),
    #[error("DICOM : {0}")]
    Dicom(String),
    /// Metadata without the per-frame functional groups of every frame:
    /// which segment and slice a frame holds is unknown.
    #[error(
        "les métadonnées ne décrivent pas les frames ({described} sur {frames} : Per-Frame Functional Groups)"
    )]
    UndescribedFrames { frames: u32, described: u32 },
    /// The configured UID root was refused (see `crate::uid`).
    #[error("{0}")]
    Uid(#[from] crate::uid::UidRootError),
}

/// Descriptive attributes of the exported SEG.
#[derive(Debug, Clone, PartialEq)]
pub struct SegExportOptions {
    pub series_description: String,
    pub series_number: i32,
    /// Content Label (CS: upper case, at most 16 characters).
    pub content_label: String,
    /// Content Creator's Name (PN): the user who made the segmentation;
    /// absent or blank is written as `UNKNOWN^^^`.
    pub creator: Option<String>,
    /// Institution Name (General Equipment): the `institutionName` of the
    /// viewer's configuration; not written when absent or blank.
    pub institution: Option<String>,
    /// `YYYYMMDD` / `HHMMSS`; empty means the source study date and time.
    pub content_date: String,
    pub content_time: String,
    /// BINARY (default) or FRACTIONAL: with FRACTIONAL, a pixel of a layer
    /// with `fractions` is written as its fraction, one without as fully in.
    pub segmentation_type: SegmentationType,
    /// Content Description (LO, 64): what the series says it is. `None` or
    /// blank: the series description.
    pub content_description: Option<String>,
    /// The SEG this one refines, named by a second item of the Referenced
    /// Series Sequence (Common Instance Reference), after the images'.
    pub source_seg: Option<SourceSegRef>,
}

/// An instance of a SEG series, referenced as the source of another SEG.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SourceSegRef {
    pub series_uid: String,
    pub sop_class_uid: String,
    pub sop_instance_uid: String,
}

impl Default for SegExportOptions {
    fn default() -> Self {
        SegExportOptions {
            series_description: "Segmentation".into(),
            series_number: 300,
            content_label: "SEGMENTATION".into(),
            creator: None,
            institution: None,
            content_date: String::new(),
            content_time: String::new(),
            segmentation_type: SegmentationType::Binary,
            content_description: None,
            source_seg: None,
        }
    }
}

/// A Part 10 SEG instance ready for STOW-RS.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedSeg {
    pub part10: Vec<u8>,
    pub series_uid: String,
    pub sop_uid: String,
    pub frames: usize,
}

pub(crate) type Element = DataElement<InMemDicomObject>;

/// Decimal String: at most 16 characters.
pub(crate) fn format_ds(value: f64) -> String {
    let plain = format!("{value}");
    if plain.len() <= 16 {
        return plain;
    }
    for precision in (0..=14).rev() {
        let fixed = format!("{value:.precision$}");
        let trimmed = if fixed.contains('.') {
            fixed
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_string()
        } else {
            fixed
        };
        if trimmed.len() <= 16
            && trimmed
                .parse::<f64>()
                .is_ok_and(|v| v != 0.0 || value == 0.0)
        {
            return trimmed;
        }
    }
    format!("{value:.6e}")
}

pub(crate) fn text(tag: Tag, vr: VR, value: &str) -> Element {
    DataElement::new(tag, vr, PrimitiveValue::from(value))
}

/// A single-valued LO/SH/PN string: no backslash (value separator) or
/// control characters, at most `max` characters.
/// Content Creator's Name of a SEG made by `user`, in DICOM form
/// (`Family^Given`, see `crate::person`), `UNKNOWN^^^` if unknown.
fn content_creator_name(user: Option<&str>) -> String {
    user.and_then(crate::person::dicom_person_name)
        .unwrap_or_else(|| "UNKNOWN^^^".into())
}

/// `value` when it holds more than spaces.
pub(crate) fn non_blank(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.trim().is_empty())
}

pub(crate) fn single_value(value: &str, max: usize) -> String {
    value
        .chars()
        .map(|c| if c == '\\' || c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

pub(crate) fn lo(tag: Tag, value: &str) -> Element {
    text(tag, VR::LO, &single_value(value, 64))
}

pub(crate) fn decimals(tag: Tag, values: &[f64]) -> Element {
    let strings: Vec<String> = values.iter().copied().map(format_ds).collect();
    DataElement::new(tag, VR::DS, PrimitiveValue::Strs(strings.into()))
}

pub(crate) fn shorts(tag: Tag, values: &[u16]) -> Element {
    DataElement::new(
        tag,
        VR::US,
        PrimitiveValue::U16(values.iter().copied().collect()),
    )
}

pub(crate) fn sequence(tag: Tag, items: Vec<InMemDicomObject>) -> Element {
    DataElement::new(tag, VR::SQ, DataSetSequence::from(items))
}

pub(crate) fn item(elements: impl IntoIterator<Item = Element>) -> InMemDicomObject {
    InMemDicomObject::from_element_iter(elements)
}

pub(crate) fn code_item(code: &Code) -> InMemDicomObject {
    item([
        text(tags::CODE_VALUE, VR::SH, &single_value(&code.value, 16)),
        text(
            tags::CODING_SCHEME_DESIGNATOR,
            VR::SH,
            &single_value(&code.scheme, 16),
        ),
        lo(tags::CODE_MEANING, &code.meaning),
    ])
}

/// `code` as an item, with the `modifiers` in a sequence of `modifier_tag`.
fn code_item_with(code: &Code, modifier_tag: Tag, modifiers: &[Code]) -> InMemDicomObject {
    let mut item = code_item(code);
    if !modifiers.is_empty() {
        item.put(sequence(
            modifier_tag,
            modifiers.iter().map(code_item).collect(),
        ));
    }
    item
}

/// Segment item with the DICOM Segment Number `number`.
fn segment_item(segment: &Segment, number: u16) -> InMemDicomObject {
    let mut elements = vec![
        shorts(tags::SEGMENT_NUMBER, &[number]),
        lo(tags::SEGMENT_LABEL, &segment.label),
        text(
            tags::SEGMENT_ALGORITHM_TYPE,
            VR::CS,
            segment.algorithm.as_dicom(),
        ),
        sequence(
            tags::SEGMENTED_PROPERTY_CATEGORY_CODE_SEQUENCE,
            vec![code_item(&segment.category)],
        ),
        sequence(
            tags::SEGMENTED_PROPERTY_TYPE_CODE_SEQUENCE,
            vec![code_item_with(
                &segment.kind,
                tags::SEGMENTED_PROPERTY_TYPE_MODIFIER_CODE_SEQUENCE,
                &segment.type_modifiers,
            )],
        ),
        shorts(
            tags::RECOMMENDED_DISPLAY_CIE_LAB_VALUE,
            &srgb_to_dicom_lab(segment.color),
        ),
    ];
    // The segment's own algorithm name; "OxideViewer" only for a segment made
    // here by a non-manual tool (interpolation) that names none.
    match non_blank(segment.algorithm_name.as_deref()) {
        Some(name) => elements.push(lo(tags::SEGMENT_ALGORITHM_NAME, name)),
        None if segment.algorithm != AlgorithmType::Manual => {
            elements.push(text(tags::SEGMENT_ALGORITHM_NAME, VR::LO, "OxideViewer"));
        }
        None => {}
    }
    if let Some(region) = &segment.anatomic_region {
        elements.push(sequence(
            tags::ANATOMIC_REGION_SEQUENCE,
            vec![code_item_with(
                region,
                tags::ANATOMIC_REGION_MODIFIER_SEQUENCE,
                &segment.anatomic_region_modifiers,
            )],
        ));
    }
    // Tracking ID and UID go together (PS3.3 C.8.20.2): one without the
    // other, or a UID that is not one, is not written.
    if let Some(tracking) = &segment.tracking {
        let id = single_value(&tracking.id, 64);
        if !id.is_empty() && crate::uid::is_valid_uid(&tracking.uid) {
            elements.push(text(tags::TRACKING_ID, VR::UT, &id));
            elements.push(text(tags::TRACKING_UID, VR::UI, &tracking.uid));
        }
    }
    item(elements)
}

/// Geometry of every slice of the stack, which must be single-frame instances.
fn slice_planes(stack: &ImageStack) -> Result<Vec<(&InstanceMeta, ImagePlane)>, SegError> {
    stack
        .frames
        .iter()
        .map(|f| {
            let meta = &stack.instances[f.instance];
            if meta.pixel.as_ref().is_some_and(|p| p.number_of_frames > 1) {
                return Err(SegError::Unsupported("séries multiframes".into()));
            }
            let plane = meta
                .plane
                .ok_or_else(|| SegError::Unsupported("images sans géométrie patient".into()))?;
            Ok((meta, plane))
        })
        .collect()
}

/// A fraction map value (`fraction × 255`) scaled to `0..=max`, at least 1:
/// a labelled pixel is never written as outside its segment.
fn scale_fraction(fraction: u8, max: u8) -> u8 {
    let scaled = (u32::from(fraction) * u32::from(max) + 127) / 255;
    scaled.clamp(1, u32::from(max)) as u8
}

/// DICOM Segment Number given by `encode_seg` to the segment with label
/// value `label`: segments are numbered 1..n in label order.
pub fn dicom_segment_number(segments: &[Segment], label: u8) -> Option<u16> {
    let below = segments.iter().filter(|s| s.number < label).count();
    segments
        .iter()
        .any(|s| s.number == label)
        .then_some(below as u16 + 1)
}

/// Encodes the labelmap as a BINARY DICOM SEG: one frame per (segment,
/// non-empty slice), ordered by segment then stack position. Segments are
/// renumbered 1..n in label order, as BINARY SEGs require.
pub fn encode_seg(
    map: &Labelmap,
    segments: &[Segment],
    stack: &ImageStack,
    options: &SegExportOptions,
) -> Result<EncodedSeg, SegError> {
    let layer = SegLayerRef {
        map,
        segments,
        fractions: None,
    };
    encode_seg_layers(&[layer], stack, options)
}

/// Encodes layers of segments as one DICOM SEG (`options.segmentation_type`,
/// BINARY by default). Segments of different layers may overlap (a
/// multi-label segmentation); one frame per (segment, non-empty slice),
/// ordered by layer, segment, then stack position. Segments are renumbered
/// 1..n in that order: with one layer, as [`dicom_segment_number`] says.
/// FRACTIONAL: a labelled pixel is written as its fraction of the layer's
/// `fractions` (at least 1), scaled to the Maximum Fractional Value, else
/// as the maximum.
pub fn encode_seg_layers(
    layers: &[SegLayerRef],
    stack: &ImageStack,
    options: &SegExportOptions,
) -> Result<EncodedSeg, SegError> {
    crate::uid::check_uid_root()?;
    if let Some(source) = &options.source_seg {
        let uids = [
            &source.series_uid,
            &source.sop_class_uid,
            &source.sop_instance_uid,
        ];
        if let Some(bad) = uids.iter().find(|u| !crate::uid::is_valid_uid(u)) {
            return Err(SegError::Unsupported(format!(
                "UID invalide de la SEG source : « {bad} »"
            )));
        }
    }
    let first_layer = layers.first().ok_or(SegError::Empty)?;
    let (cols, rows) = (first_layer.map.cols, first_layer.map.rows);
    for layer in layers {
        let fractions_fit = layer
            .fractions
            .is_none_or(|f| (f.cols, f.rows, f.slices) == (cols, rows, stack.len()));
        if layer.map.slices != stack.len() || (layer.map.cols, layer.map.rows) != (cols, rows) {
            return Err(SegError::Unsupported(
                "labelmap et pile de tailles différentes".into(),
            ));
        }
        if !fractions_fit {
            return Err(SegError::Unsupported(
                "fractions et labelmap de tailles différentes".into(),
            ));
        }
    }
    let fractional_max = match options.segmentation_type {
        SegmentationType::Binary => None,
        SegmentationType::Fractional { max: 0, .. } => {
            return Err(SegError::Unsupported(
                "valeur fractionnaire maximale nulle".into(),
            ));
        }
        SegmentationType::Fractional { max, .. } => Some(max),
    };
    let planes = slice_planes(stack)?;
    // Segments in DICOM order: by layer, then by label.
    let segments: Vec<(usize, &Segment)> = layers
        .iter()
        .enumerate()
        .flat_map(|(l, layer)| {
            let mut segments: Vec<&Segment> = layer.segments.iter().collect();
            segments.sort_by_key(|s| s.number);
            segments.into_iter().map(move |s| (l, s))
        })
        .collect();
    if segments.len() > usize::from(u16::MAX) {
        return Err(SegError::Unsupported("trop de segments".into()));
    }
    // (DICOM segment number, layer, label, slice) of each frame.
    let frames: Vec<(u16, usize, u8, usize)> = segments
        .iter()
        .enumerate()
        .flat_map(|(i, &(l, s))| {
            let map = layers[l].map;
            (0..map.slices)
                .filter(move |&k| map.slice_has(s.number, k))
                .map(move |k| (i as u16 + 1, l, s.number, k))
        })
        .collect();
    if frames.is_empty() {
        return Err(SegError::Empty);
    }
    let segments: Vec<&Segment> = segments.into_iter().map(|(_, s)| s).collect();
    let (first, first_plane) = planes[0];
    let source = |tag| first.raw.str(tag).unwrap_or_default();

    let pixels_per_frame = cols * rows;
    let packed = match fractional_max {
        // Frames packed bit by bit, least significant bit first, without
        // padding between frames; padded to an even length.
        None => {
            let mut packed = vec![
                0u8;
                (frames.len() * pixels_per_frame)
                    .div_ceil(8)
                    .next_multiple_of(2)
            ];
            for (f, &(_, l, number, k)) in frames.iter().enumerate() {
                for (p, &label) in layers[l].map.slice(k).iter().enumerate() {
                    if label == number {
                        let bit = f * pixels_per_frame + p;
                        packed[bit / 8] |= 1 << (bit % 8);
                    }
                }
            }
            packed
        }
        // One byte per pixel.
        Some(max) => {
            let mut bytes = vec![0u8; (frames.len() * pixels_per_frame).next_multiple_of(2)];
            for (f, &(_, l, number, k)) in frames.iter().enumerate() {
                let fractions = layers[l].fractions.map(|m| m.slice(k));
                let out = &mut bytes[f * pixels_per_frame..(f + 1) * pixels_per_frame];
                for (p, &label) in layers[l].map.slice(k).iter().enumerate() {
                    if label == number {
                        out[p] = match fractions {
                            Some(fr) => scale_fraction(fr[p], max),
                            None => max,
                        };
                    }
                }
            }
            bytes
        }
    };

    let spacing_between = match planes.as_slice() {
        [(_, a), (_, b), ..] => (b.position - a.position).norm(),
        _ => first_plane.slice_thickness.unwrap_or(1.0),
    };
    let shared = item([
        sequence(
            tags::PLANE_ORIENTATION_SEQUENCE,
            vec![item([decimals(
                tags::IMAGE_ORIENTATION_PATIENT,
                &[
                    first_plane.row_cosines.x,
                    first_plane.row_cosines.y,
                    first_plane.row_cosines.z,
                    first_plane.col_cosines.x,
                    first_plane.col_cosines.y,
                    first_plane.col_cosines.z,
                ],
            )])],
        ),
        sequence(
            tags::PIXEL_MEASURES_SEQUENCE,
            vec![item([
                decimals(
                    tags::PIXEL_SPACING,
                    &[first_plane.row_spacing, first_plane.col_spacing],
                ),
                decimals(
                    tags::SLICE_THICKNESS,
                    &[first_plane.slice_thickness.unwrap_or(spacing_between)],
                ),
                decimals(tags::SPACING_BETWEEN_SLICES, &[spacing_between]),
            ])],
        ),
    ]);
    let per_frame: Vec<InMemDicomObject> = frames
        .iter()
        .map(|&(number, _, _, k)| {
            let (meta, plane) = planes[k];
            item([
                sequence(
                    tags::DERIVATION_IMAGE_SEQUENCE,
                    vec![item([
                        sequence(
                            tags::SOURCE_IMAGE_SEQUENCE,
                            vec![item([
                                text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, &meta.sop_class_uid),
                                text(
                                    tags::REFERENCED_SOP_INSTANCE_UID,
                                    VR::UI,
                                    &meta.sop_instance_uid,
                                ),
                                sequence(
                                    tags::PURPOSE_OF_REFERENCE_CODE_SEQUENCE,
                                    vec![code_item(&Code::new(
                                        "121322",
                                        "DCM",
                                        "Source image for image processing operation",
                                    ))],
                                ),
                            ])],
                        ),
                        sequence(
                            tags::DERIVATION_CODE_SEQUENCE,
                            vec![code_item(&Code::new("113076", "DCM", "Segmentation"))],
                        ),
                    ])],
                ),
                sequence(
                    tags::FRAME_CONTENT_SEQUENCE,
                    vec![item([DataElement::new(
                        tags::DIMENSION_INDEX_VALUES,
                        VR::UL,
                        PrimitiveValue::U32(
                            [u32::from(number), k as u32 + 1].into_iter().collect(),
                        ),
                    )])],
                ),
                sequence(
                    tags::PLANE_POSITION_SEQUENCE,
                    vec![item([decimals(
                        tags::IMAGE_POSITION_PATIENT,
                        &[plane.position.x, plane.position.y, plane.position.z],
                    )])],
                ),
                sequence(
                    tags::SEGMENT_IDENTIFICATION_SEQUENCE,
                    vec![item([shorts(tags::REFERENCED_SEGMENT_NUMBER, &[number])])],
                ),
            ])
        })
        .collect();

    let bits: u16 = if fractional_max.is_some() { 8 } else { 1 };
    let dimension_uid = generate_uid();
    let dimension = |pointer: Tag, group: Tag, label: &str| {
        item([
            text(tags::DIMENSION_ORGANIZATION_UID, VR::UI, &dimension_uid),
            DataElement::new(
                tags::DIMENSION_INDEX_POINTER,
                VR::AT,
                PrimitiveValue::Tags([pointer].into_iter().collect()),
            ),
            DataElement::new(
                tags::FUNCTIONAL_GROUP_POINTER,
                VR::AT,
                PrimitiveValue::Tags([group].into_iter().collect()),
            ),
            text(tags::DIMENSION_DESCRIPTION_LABEL, VR::LO, label),
        ])
    };
    let referenced_instances: Vec<InMemDicomObject> = stack
        .instances
        .iter()
        .map(|m| {
            item([
                text(tags::REFERENCED_SOP_CLASS_UID, VR::UI, &m.sop_class_uid),
                text(
                    tags::REFERENCED_SOP_INSTANCE_UID,
                    VR::UI,
                    &m.sop_instance_uid,
                ),
            ])
        })
        .collect();

    // The images' series first, then the SEG this one refines (Common
    // Instance Reference): readers take the first item for the images.
    let mut referenced_series = vec![item([
        text(tags::SERIES_INSTANCE_UID, VR::UI, &first.series_uid),
        sequence(tags::REFERENCED_INSTANCE_SEQUENCE, referenced_instances),
    ])];
    if let Some(source) = &options.source_seg {
        referenced_series.push(item([
            text(tags::SERIES_INSTANCE_UID, VR::UI, &source.series_uid),
            sequence(
                tags::REFERENCED_INSTANCE_SEQUENCE,
                vec![item([
                    text(
                        tags::REFERENCED_SOP_CLASS_UID,
                        VR::UI,
                        &source.sop_class_uid,
                    ),
                    text(
                        tags::REFERENCED_SOP_INSTANCE_UID,
                        VR::UI,
                        &source.sop_instance_uid,
                    ),
                ])],
            ),
        ]));
    }
    let series_uid = generate_uid();
    let sop_uid = generate_uid();
    let content_date = if options.content_date.is_empty() {
        source(tags::STUDY_DATE)
    } else {
        options.content_date.clone()
    };
    let content_time = if options.content_time.is_empty() {
        source(tags::STUDY_TIME)
    } else {
        options.content_time.clone()
    };
    let obj = InMemDicomObject::from_element_iter([
        text(tags::SPECIFIC_CHARACTER_SET, VR::CS, "ISO_IR 192"),
        text(tags::IMAGE_TYPE, VR::CS, "DERIVED\\PRIMARY"),
        text(tags::SOP_CLASS_UID, VR::UI, uids::SEGMENTATION_STORAGE),
        text(tags::SOP_INSTANCE_UID, VR::UI, &sop_uid),
        text(tags::STUDY_DATE, VR::DA, &source(tags::STUDY_DATE)),
        text(tags::SERIES_DATE, VR::DA, &content_date),
        text(tags::CONTENT_DATE, VR::DA, &content_date),
        text(tags::STUDY_TIME, VR::TM, &source(tags::STUDY_TIME)),
        text(tags::SERIES_TIME, VR::TM, &content_time),
        text(tags::CONTENT_TIME, VR::TM, &content_time),
        text(
            tags::ACCESSION_NUMBER,
            VR::SH,
            &source(tags::ACCESSION_NUMBER),
        ),
        text(tags::MODALITY, VR::CS, "SEG"),
        text(tags::MANUFACTURER, VR::LO, "OxideViewer"),
        text(
            tags::REFERRING_PHYSICIAN_NAME,
            VR::PN,
            &source(tags::REFERRING_PHYSICIAN_NAME),
        ),
        text(
            tags::STUDY_DESCRIPTION,
            VR::LO,
            &source(tags::STUDY_DESCRIPTION),
        ),
        text(
            tags::SERIES_DESCRIPTION,
            VR::LO,
            &single_value(&options.series_description, 64),
        ),
        text(tags::MANUFACTURER_MODEL_NAME, VR::LO, "OxideViewer"),
        sequence(tags::REFERENCED_SERIES_SEQUENCE, referenced_series),
        text(tags::PATIENT_NAME, VR::PN, &source(tags::PATIENT_NAME)),
        text(tags::PATIENT_ID, VR::LO, &source(tags::PATIENT_ID)),
        text(
            tags::PATIENT_BIRTH_DATE,
            VR::DA,
            &source(tags::PATIENT_BIRTH_DATE),
        ),
        text(tags::PATIENT_SEX, VR::CS, &source(tags::PATIENT_SEX)),
        text(tags::DEVICE_SERIAL_NUMBER, VR::LO, "0"),
        text(tags::SOFTWARE_VERSIONS, VR::LO, env!("CARGO_PKG_VERSION")),
        text(tags::STUDY_INSTANCE_UID, VR::UI, &first.study_uid),
        text(tags::SERIES_INSTANCE_UID, VR::UI, &series_uid),
        text(tags::STUDY_ID, VR::SH, &source(tags::STUDY_ID)),
        text(
            tags::SERIES_NUMBER,
            VR::IS,
            &options.series_number.to_string(),
        ),
        text(tags::INSTANCE_NUMBER, VR::IS, "1"),
        text(
            tags::FRAME_OF_REFERENCE_UID,
            VR::UI,
            &first.frame_of_reference_uid.clone().unwrap_or_default(),
        ),
        text(tags::POSITION_REFERENCE_INDICATOR, VR::LO, ""),
        sequence(
            tags::DIMENSION_ORGANIZATION_SEQUENCE,
            vec![item([text(
                tags::DIMENSION_ORGANIZATION_UID,
                VR::UI,
                &dimension_uid,
            )])],
        ),
        sequence(
            tags::DIMENSION_INDEX_SEQUENCE,
            vec![
                dimension(
                    tags::REFERENCED_SEGMENT_NUMBER,
                    tags::SEGMENT_IDENTIFICATION_SEQUENCE,
                    "ReferencedSegmentNumber",
                ),
                dimension(
                    tags::IMAGE_POSITION_PATIENT,
                    tags::PLANE_POSITION_SEQUENCE,
                    "ImagePositionPatient",
                ),
            ],
        ),
        shorts(tags::SAMPLES_PER_PIXEL, &[1]),
        text(tags::PHOTOMETRIC_INTERPRETATION, VR::CS, "MONOCHROME2"),
        text(tags::NUMBER_OF_FRAMES, VR::IS, &frames.len().to_string()),
        shorts(tags::ROWS, &[rows as u16]),
        shorts(tags::COLUMNS, &[cols as u16]),
        shorts(tags::BITS_ALLOCATED, &[bits]),
        shorts(tags::BITS_STORED, &[bits]),
        shorts(tags::HIGH_BIT, &[bits - 1]),
        shorts(tags::PIXEL_REPRESENTATION, &[0]),
        text(tags::LOSSY_IMAGE_COMPRESSION, VR::CS, "00"),
        sequence(tags::SHARED_FUNCTIONAL_GROUPS_SEQUENCE, vec![shared]),
        sequence(tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE, per_frame),
        text(
            tags::CONTENT_LABEL,
            VR::CS,
            &single_value(&options.content_label, 16)
                .to_uppercase()
                .replace(' ', "_"),
        ),
        lo(
            tags::CONTENT_DESCRIPTION,
            non_blank(options.content_description.as_deref())
                .unwrap_or(&options.series_description),
        ),
        text(
            tags::CONTENT_CREATOR_NAME,
            VR::PN,
            &content_creator_name(options.creator.as_deref()),
        ),
        text(
            tags::SEGMENTATION_TYPE,
            VR::CS,
            if fractional_max.is_some() {
                "FRACTIONAL"
            } else {
                "BINARY"
            },
        ),
        sequence(
            tags::SEGMENT_SEQUENCE,
            segments
                .iter()
                .enumerate()
                .map(|(i, s)| segment_item(s, i as u16 + 1))
                .collect(),
        ),
        DataElement::new(tags::PIXEL_DATA, VR::OB, PrimitiveValue::from(packed)),
    ]);
    let mut obj = obj;
    if let Some(institution) = non_blank(options.institution.as_deref()) {
        obj.put(lo(tags::INSTITUTION_NAME, institution));
    }
    if let SegmentationType::Fractional { kind, max } = options.segmentation_type {
        obj.put(text(
            tags::SEGMENTATION_FRACTIONAL_TYPE,
            VR::CS,
            kind.as_dicom(),
        ));
        obj.put(shorts(tags::MAXIMUM_FRACTIONAL_VALUE, &[u16::from(max)]));
    }
    let file = obj
        .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
        .map_err(|e| SegError::Dicom(e.to_string()))?;
    let mut part10 = Vec::new();
    file.write_all(&mut part10)
        .map_err(|e| SegError::Dicom(e.to_string()))?;
    Ok(EncodedSeg {
        part10,
        series_uid,
        sop_uid,
        frames: frames.len(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::seg::model::{AlgorithmType, Labelmap, Segment, Tracking};
    use crate::stack::ImageStack;
    use crate::study::InstanceMeta;
    use dicom_dictionary_std::{tags, uids};
    use dicom_object::{DefaultDicomObject, InMemDicomObject};
    use serde_json::json;

    /// `slices` axial 4×4 CT instances, 2 mm apart, listed in `order`.
    pub(crate) fn stack_with_order(order: &[usize]) -> ImageStack {
        let instances = order
            .iter()
            .map(|&k| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
                        "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
                        "00080018": {"vr": "UI", "Value": [format!("1.2.3.4.{k}")]},
                        "00080016": {"vr": "UI", "Value": [uids::CT_IMAGE_STORAGE]},
                        "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^John"}]},
                        "00100020": {"vr": "LO", "Value": ["PID1"]},
                        "00080020": {"vr": "DA", "Value": ["20240115"]},
                        "00200052": {"vr": "UI", "Value": ["1.9"]},
                        "00280010": {"vr": "US", "Value": [4]},
                        "00280011": {"vr": "US", "Value": [4]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [-2.0, -2.0, 2.0 * k as f64]},
                        "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                        "00280030": {"vr": "DS", "Value": [1.0, 1.0]},
                        "00180050": {"vr": "DS", "Value": [2.0]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        ImageStack::from_series(instances)
    }

    pub(crate) fn stack(slices: usize) -> ImageStack {
        stack_with_order(&(0..slices).collect::<Vec<_>>())
    }

    pub(crate) fn open(bytes: &[u8]) -> DefaultDicomObject {
        assert_eq!(&bytes[128..132], b"DICM");
        dicom_object::from_reader(&bytes[128..]).unwrap()
    }

    fn text(obj: &InMemDicomObject, tag: dicom_core::Tag) -> String {
        obj.element(tag)
            .unwrap()
            .to_str()
            .unwrap()
            .trim_end_matches(['\0', ' '])
            .to_string()
    }

    fn items(obj: &InMemDicomObject, tag: dicom_core::Tag) -> Vec<InMemDicomObject> {
        obj.element(tag).unwrap().items().unwrap().to_vec()
    }

    #[test]
    fn encode_has_required_modules_and_values() {
        let mut map = Labelmap::new(4, 4, 3);
        map.set(1, 1, 0, 1);
        map.set(2, 2, 2, 1);
        let segments = vec![Segment::new(1)];
        let encoded = encode_seg(&map, &segments, &stack(3), &SegExportOptions::default()).unwrap();
        assert_eq!(encoded.frames, 2);
        let obj = open(&encoded.part10);
        assert_eq!(
            obj.meta().transfer_syntax(),
            uids::EXPLICIT_VR_LITTLE_ENDIAN
        );
        assert_eq!(text(&obj, tags::SOP_CLASS_UID), uids::SEGMENTATION_STORAGE);
        assert_eq!(text(&obj, tags::SOP_INSTANCE_UID), encoded.sop_uid);
        assert_eq!(text(&obj, tags::SERIES_INSTANCE_UID), encoded.series_uid);
        assert_eq!(text(&obj, tags::MODALITY), "SEG");
        assert_eq!(text(&obj, tags::STUDY_INSTANCE_UID), "1.2.3");
        assert_eq!(text(&obj, tags::PATIENT_NAME), "Doe^John");
        assert_eq!(text(&obj, tags::PATIENT_ID), "PID1");
        assert_eq!(text(&obj, tags::FRAME_OF_REFERENCE_UID), "1.9");
        assert_eq!(text(&obj, tags::SEGMENTATION_TYPE), "BINARY");
        assert_eq!(text(&obj, tags::CONTENT_LABEL), "SEGMENTATION");
        assert_eq!(text(&obj, tags::CONTENT_DATE), "20240115");
        assert_eq!(text(&obj, tags::NUMBER_OF_FRAMES), "2");
        for (tag, value) in [
            (tags::ROWS, 4),
            (tags::COLUMNS, 4),
            (tags::BITS_ALLOCATED, 1),
            (tags::BITS_STORED, 1),
            (tags::HIGH_BIT, 0),
        ] {
            assert_eq!(obj.element(tag).unwrap().to_int::<u16>().unwrap(), value);
        }
        let segment = &items(&obj, tags::SEGMENT_SEQUENCE)[0];
        assert_eq!(
            segment
                .element(tags::SEGMENT_NUMBER)
                .unwrap()
                .to_int::<u16>()
                .unwrap(),
            1
        );
        assert_eq!(text(segment, tags::SEGMENT_LABEL), "Segment 1");
        assert_eq!(text(segment, tags::SEGMENT_ALGORITHM_TYPE), "MANUAL");
        let category = &items(segment, tags::SEGMENTED_PROPERTY_CATEGORY_CODE_SEQUENCE)[0];
        assert_eq!(text(category, tags::CODE_VALUE), "85756007");
        assert_eq!(
            segment
                .element(tags::RECOMMENDED_DISPLAY_CIE_LAB_VALUE)
                .unwrap()
                .to_multi_int::<u16>()
                .unwrap()
                .len(),
            3
        );
        let shared = &items(&obj, tags::SHARED_FUNCTIONAL_GROUPS_SEQUENCE)[0];
        let measures = &items(shared, tags::PIXEL_MEASURES_SEQUENCE)[0];
        assert_eq!(
            measures
                .element(tags::PIXEL_SPACING)
                .unwrap()
                .to_multi_float64()
                .unwrap(),
            vec![1.0, 1.0]
        );
        assert_eq!(
            measures
                .element(tags::SPACING_BETWEEN_SLICES)
                .unwrap()
                .to_float64()
                .unwrap(),
            2.0
        );
        assert_eq!(items(&obj, tags::DIMENSION_INDEX_SEQUENCE).len(), 2);
        let frame = &items(&obj, tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE)[0];
        let derivation = &items(frame, tags::DERIVATION_IMAGE_SEQUENCE)[0];
        let source = &items(derivation, tags::SOURCE_IMAGE_SEQUENCE)[0];
        assert_eq!(text(source, tags::REFERENCED_SOP_INSTANCE_UID), "1.2.3.4.0");
        let referenced = &items(&obj, tags::REFERENCED_SERIES_SEQUENCE)[0];
        assert_eq!(text(referenced, tags::SERIES_INSTANCE_UID), "1.2.3.4");
        assert_eq!(
            items(referenced, tags::REFERENCED_INSTANCE_SEQUENCE).len(),
            3
        );
    }

    #[test]
    fn frames_are_bit_packed_lsb_first() {
        let mut map = Labelmap::new(4, 4, 1);
        map.set(3, 0, 0, 1);
        map.set(0, 1, 0, 1);
        let encoded = encode_seg(
            &map,
            &[Segment::new(1)],
            &stack(1),
            &SegExportOptions::default(),
        )
        .unwrap();
        let pixels = open(&encoded.part10)
            .element(tags::PIXEL_DATA)
            .unwrap()
            .to_bytes()
            .unwrap()
            .to_vec();
        assert_eq!(pixels, vec![0b0001_1000, 0]);
    }

    #[test]
    fn frames_follow_segment_then_position_order() {
        let mut map = Labelmap::new(4, 4, 3);
        map.set(0, 0, 2, 1);
        map.set(0, 0, 0, 1);
        map.set(1, 1, 1, 2);
        let segments = vec![Segment::new(1), Segment::new(2)];
        let encoded = encode_seg(&map, &segments, &stack(3), &SegExportOptions::default()).unwrap();
        let obj = open(&encoded.part10);
        let frames: Vec<(u16, f64)> = items(&obj, tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE)
            .iter()
            .map(|f| {
                let seg = items(f, tags::SEGMENT_IDENTIFICATION_SEQUENCE)[0]
                    .element(tags::REFERENCED_SEGMENT_NUMBER)
                    .unwrap()
                    .to_int::<u16>()
                    .unwrap();
                let z = items(f, tags::PLANE_POSITION_SEQUENCE)[0]
                    .element(tags::IMAGE_POSITION_PATIENT)
                    .unwrap()
                    .to_multi_float64()
                    .unwrap()[2];
                (seg, z)
            })
            .collect();
        assert_eq!(frames, vec![(1, 0.0), (1, 4.0), (2, 2.0)]);
    }

    #[test]
    fn empty_segment_is_declared_without_frames() {
        let mut map = Labelmap::new(4, 4, 1);
        map.set(0, 0, 0, 1);
        let encoded = encode_seg(
            &map,
            &[Segment::new(1), Segment::new(2)],
            &stack(1),
            &SegExportOptions::default(),
        )
        .unwrap();
        let obj = open(&encoded.part10);
        assert_eq!(items(&obj, tags::SEGMENT_SEQUENCE).len(), 2);
        assert_eq!(encoded.frames, 1);
    }

    #[test]
    fn encode_rejects_empty_segmentation() {
        let map = Labelmap::new(4, 4, 1);
        let err = encode_seg(
            &map,
            &[Segment::new(1)],
            &stack(1),
            &SegExportOptions::default(),
        )
        .unwrap_err();
        assert_eq!(err, SegError::Empty);
    }

    #[test]
    fn encode_rejects_stack_without_geometry() {
        let mut s = stack(1);
        s.instances[0].plane = None;
        let mut map = Labelmap::new(4, 4, 1);
        map.set(0, 0, 0, 1);
        let err =
            encode_seg(&map, &[Segment::new(1)], &s, &SegExportOptions::default()).unwrap_err();
        assert!(matches!(err, SegError::Unsupported(_)));
    }

    #[test]
    fn segments_are_renumbered_from_one() {
        let mut map = Labelmap::new(4, 4, 1);
        map.set(0, 0, 0, 3);
        map.set(1, 0, 0, 5);
        let segments = vec![Segment::new(3), Segment::new(5)];
        let encoded = encode_seg(&map, &segments, &stack(1), &SegExportOptions::default()).unwrap();
        let obj = open(&encoded.part10);
        let numbers: Vec<u16> = items(&obj, tags::SEGMENT_SEQUENCE)
            .iter()
            .map(|s| {
                s.element(tags::SEGMENT_NUMBER)
                    .unwrap()
                    .to_int::<u16>()
                    .unwrap()
            })
            .collect();
        assert_eq!(numbers, vec![1, 2]);
        let referenced: Vec<u16> = items(&obj, tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE)
            .iter()
            .map(|f| {
                items(f, tags::SEGMENT_IDENTIFICATION_SEQUENCE)[0]
                    .element(tags::REFERENCED_SEGMENT_NUMBER)
                    .unwrap()
                    .to_int::<u16>()
                    .unwrap()
            })
            .collect();
        assert_eq!(referenced, vec![1, 2]);
    }

    #[test]
    fn long_strings_are_single_valued_and_bounded() {
        let mut map = Labelmap::new(4, 4, 1);
        map.set(0, 0, 0, 1);
        let mut segment = Segment::new(1);
        segment.label = format!("Foo\\Bar\n{}", "x".repeat(80));
        let options = SegExportOptions {
            series_description: "a\\b".into(),
            ..SegExportOptions::default()
        };
        let encoded = encode_seg(&map, &[segment], &stack(1), &options).unwrap();
        let obj = open(&encoded.part10);
        let label = text(&items(&obj, tags::SEGMENT_SEQUENCE)[0], tags::SEGMENT_LABEL);
        assert!(label.starts_with("Foo Bar x"));
        assert!(!label.contains('\\') && label.chars().count() <= 64);
        assert_eq!(text(&obj, tags::SERIES_DESCRIPTION), "a b");
    }

    #[test]
    fn institution_name_is_the_configured_one() {
        let mut map = Labelmap::new(4, 4, 1);
        map.set(0, 0, 0, 1);
        let institution = |institution: Option<&str>| {
            let options = SegExportOptions {
                institution: institution.map(str::to_owned),
                ..SegExportOptions::default()
            };
            let encoded = encode_seg(&map, &[Segment::new(1)], &stack(1), &options).unwrap();
            open(&encoded.part10)
                .element(tags::INSTITUTION_NAME)
                .ok()
                .map(|e| e.to_str().unwrap().trim_end().to_owned())
        };
        assert_eq!(
            institution(Some("Hôpital Exemple")).as_deref(),
            Some("Hôpital Exemple")
        );
        assert_eq!(institution(None), None);
        assert_eq!(institution(Some("  ")), None);
    }

    #[test]
    fn content_creator_is_the_user_or_unknown() {
        let mut map = Labelmap::new(4, 4, 1);
        map.set(0, 0, 0, 1);
        let creator = |creator: Option<&str>| {
            let options = SegExportOptions {
                creator: creator.map(str::to_owned),
                ..SegExportOptions::default()
            };
            let encoded = encode_seg(&map, &[Segment::new(1)], &stack(1), &options).unwrap();
            text(&open(&encoded.part10), tags::CONTENT_CREATOR_NAME)
        };
        assert_eq!(creator(Some("Dupont^Jeanne")), "Dupont^Jeanne");
        assert_eq!(creator(Some("a\\b")), "b^a");
        assert_eq!(creator(Some("Jeanne Dupont")), "Dupont^Jeanne");
        assert_eq!(creator(Some("jeanne.dupont@chu.fr")), "dupont^jeanne");
        assert_eq!(creator(None), "UNKNOWN^^^");
        assert_eq!(creator(Some(" ")), "UNKNOWN^^^");
    }

    #[test]
    fn dimension_organization_type_is_not_claimed() {
        let mut map = Labelmap::new(4, 4, 2);
        map.set(0, 0, 0, 1);
        let encoded = encode_seg(
            &map,
            &[Segment::new(1)],
            &stack(2),
            &SegExportOptions::default(),
        )
        .unwrap();
        assert!(
            open(&encoded.part10)
                .element(tags::DIMENSION_ORGANIZATION_TYPE)
                .is_err()
        );
    }

    #[test]
    fn decimal_strings_fit_sixteen_characters() {
        assert_eq!(format_ds(1.7999999999999998), "1.8");
        assert_eq!(format_ds(-123.45678901234568), "-123.45678901235");
        assert!(format_ds(1.0e-20).len() <= 16);
        assert_eq!(format_ds(2.0), "2");
    }

    fn identified() -> Segment {
        Segment {
            label: "Poumon, gauche".into(),
            kind: Code::new("39607008", "SCT", "Lung"),
            algorithm: AlgorithmType::SemiAutomatic,
            type_modifiers: vec![Code::new("7771000", "SCT", "Left")],
            anatomic_region: Some(Code::new("816094009", "SCT", "Thorax")),
            anatomic_region_modifiers: vec![Code::new("24028007", "SCT", "Right")],
            algorithm_name: Some("Synthetic segmenter 1.0".into()),
            tracking: Some(Tracking {
                id: "lung-1".into(),
                uid: "1.2.826.0.1.3680043.10.511.30.2".into(),
            }),
            ..Segment::new(1)
        }
    }

    fn one_voxel() -> Labelmap {
        let mut map = Labelmap::new(4, 4, 3);
        map.set(1, 1, 0, 1);
        map.set(1, 1, 0, 1);
        map
    }

    fn encoded_segment(segment: Segment) -> InMemDicomObject {
        let encoded = encode_seg(
            &one_voxel(),
            &[segment],
            &stack(3),
            &SegExportOptions::default(),
        )
        .unwrap();
        items(&open(&encoded.part10), tags::SEGMENT_SEQUENCE)[0].clone()
    }

    #[test]
    fn fields_round_trip_through_encode() {
        let segment = identified();
        let encoded = encode_seg(
            &one_voxel(),
            std::slice::from_ref(&segment),
            &stack(3),
            &SegExportOptions::default(),
        )
        .unwrap();
        let (_, read) = crate::seg::decode::decode_seg(&encoded.part10, &stack(3)).unwrap();
        assert_eq!(read.len(), 1);
        let (a, b) = (&read[0], &segment);
        assert_eq!(a.type_modifiers, b.type_modifiers);
        assert_eq!(a.anatomic_region, b.anatomic_region);
        assert_eq!(a.anatomic_region_modifiers, b.anatomic_region_modifiers);
        assert_eq!(a.algorithm_name, b.algorithm_name);
        assert_eq!(a.tracking, b.tracking);
        assert_eq!(a.algorithm, AlgorithmType::SemiAutomatic);
        // Written where PS3.3 C.8.20.2 puts them.
        let item = encoded_segment(segment);
        let kind = &items(&item, tags::SEGMENTED_PROPERTY_TYPE_CODE_SEQUENCE)[0];
        assert_eq!(
            text(
                &items(kind, tags::SEGMENTED_PROPERTY_TYPE_MODIFIER_CODE_SEQUENCE)[0],
                tags::CODE_VALUE
            ),
            "7771000"
        );
        let region = &items(&item, tags::ANATOMIC_REGION_SEQUENCE)[0];
        assert_eq!(text(region, tags::CODE_VALUE), "816094009");
        assert_eq!(
            text(
                &items(region, tags::ANATOMIC_REGION_MODIFIER_SEQUENCE)[0],
                tags::CODE_VALUE
            ),
            "24028007"
        );
        assert_eq!(text(&item, tags::TRACKING_ID), "lung-1");
        assert_eq!(
            text(&item, tags::TRACKING_UID),
            "1.2.826.0.1.3680043.10.511.30.2"
        );
    }

    #[test]
    fn left_and_right_stay_distinct() {
        let side = |number: u8, modifier: Code| Segment {
            label: "Rein".into(),
            kind: Code::new("64033007", "SCT", "Kidney"),
            type_modifiers: vec![modifier],
            ..Segment::new(number)
        };
        let segments = [
            side(1, Code::new("7771000", "SCT", "Left")),
            side(2, Code::new("24028007", "SCT", "Right")),
        ];
        let mut map = Labelmap::new(4, 4, 3);
        map.set(0, 0, 0, 1);
        map.set(3, 3, 1, 2);
        let encoded = encode_seg(&map, &segments, &stack(3), &SegExportOptions::default()).unwrap();
        let (_, read) = crate::seg::decode::decode_seg(&encoded.part10, &stack(3)).unwrap();
        assert_eq!(read[0].kind, read[1].kind);
        assert_eq!(read[0].type_modifiers[0].value, "7771000");
        assert_eq!(read[1].type_modifiers[0].value, "24028007");
        assert_ne!(read[0].type_modifiers, read[1].type_modifiers);
    }

    #[test]
    fn algorithm_name_is_the_segment_s() {
        let item = encoded_segment(identified());
        assert_eq!(
            text(&item, tags::SEGMENT_ALGORITHM_NAME),
            "Synthetic segmenter 1.0"
        );
        let automatic = Segment {
            algorithm: AlgorithmType::Automatic,
            ..identified()
        };
        assert_eq!(
            text(&encoded_segment(automatic), tags::SEGMENT_ALGORITHM_TYPE),
            "AUTOMATIC"
        );
    }

    #[test]
    fn oxideviewer_only_without_a_name() {
        let unnamed = Segment {
            algorithm: AlgorithmType::SemiAutomatic,
            algorithm_name: None,
            ..Segment::new(1)
        };
        assert_eq!(
            text(&encoded_segment(unnamed), tags::SEGMENT_ALGORITHM_NAME),
            "OxideViewer"
        );
        let blank = Segment {
            algorithm: AlgorithmType::Automatic,
            algorithm_name: Some("  ".into()),
            ..Segment::new(1)
        };
        assert_eq!(
            text(&encoded_segment(blank), tags::SEGMENT_ALGORITHM_NAME),
            "OxideViewer"
        );
        // A manual segment without a name has none.
        assert!(
            encoded_segment(Segment::new(1))
                .element(tags::SEGMENT_ALGORITHM_NAME)
                .is_err()
        );
    }

    #[test]
    fn content_description_is_written_when_given() {
        let encode = |content_description: Option<&str>| {
            let options = SegExportOptions {
                series_description: "Affinage 1".into(),
                content_description: content_description.map(str::to_owned),
                ..SegExportOptions::default()
            };
            let encoded =
                encode_seg(&one_voxel(), &[Segment::new(1)], &stack(3), &options).unwrap();
            text(&open(&encoded.part10), tags::CONTENT_DESCRIPTION)
        };
        assert_eq!(encode(Some("Affinage de « Auto »")), "Affinage de « Auto »");
        // Without one, the series description, as before.
        assert_eq!(encode(None), "Affinage 1");
        assert_eq!(encode(Some("  ")), "Affinage 1");
    }

    #[test]
    fn tracking_without_a_valid_uid_is_not_written() {
        for tracking in [
            Tracking {
                id: "x".into(),
                uid: String::new(),
            },
            Tracking {
                id: "x".into(),
                uid: "1.02.3".into(),
            },
            Tracking {
                id: String::new(),
                uid: "1.2.3".into(),
            },
        ] {
            let item = encoded_segment(Segment {
                tracking: Some(tracking),
                ..Segment::new(1)
            });
            assert!(item.element(tags::TRACKING_ID).is_err());
            assert!(item.element(tags::TRACKING_UID).is_err());
        }
    }

    #[test]
    fn an_invalid_source_seg_uid_is_refused() {
        let mut map = Labelmap::new(4, 4, 2);
        map.set(1, 1, 0, 1);
        let valid = SourceSegRef {
            series_uid: "1.5.5".into(),
            sop_class_uid: uids::SEGMENTATION_STORAGE.into(),
            sop_instance_uid: "1.5.5.1".into(),
        };
        let with = |source: SourceSegRef| SegExportOptions {
            source_seg: Some(source),
            ..SegExportOptions::default()
        };
        let segments = [Segment::new(1)];
        assert!(encode_seg(&map, &segments, &stack(2), &with(valid.clone())).is_ok());
        for broken in [
            SourceSegRef {
                series_uid: "1.05.5".into(),
                ..valid.clone()
            },
            SourceSegRef {
                sop_class_uid: String::new(),
                ..valid.clone()
            },
            SourceSegRef {
                sop_instance_uid: "1.5.5.x".into(),
                ..valid.clone()
            },
        ] {
            let err = encode_seg(&map, &segments, &stack(2), &with(broken)).unwrap_err();
            assert!(
                matches!(&err, SegError::Unsupported(m) if m.contains("SEG source")),
                "{err:?}"
            );
        }
    }
}
