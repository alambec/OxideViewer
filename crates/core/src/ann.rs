//! DICOM Microscopy Bulk Simple Annotations (ANN) for the zones and
//! measurements drawn on a slide.
//!
//! Coordinates are 2D (`AnnotationCoordinateType = 2D`, no Frame of
//! Reference): (column, row) in the total pixel matrix of the referenced
//! image — the first instance of the base level — with the SCOORD
//! convention of PS3.3 C.18.6.1.1 used everywhere in the viewer: (0, 0) is
//! the top-left corner of the top-left pixel, whose centre is (0.5, 0.5).
//! Our base-level pixel coordinates are written as they are.
//! (highdicom documents the 2D origin as "relative to the centre of the
//! (1, 1) pixel"; the two readings differ by half a base pixel at most.)
//!
//! One annotation group per zone (`POLYGON`, one annotation per part, holes
//! joined by keyhole cuts) and one per measurement (`POLYLINE`, `ELLIPSE`,
//! `RECTANGLE`, `POINT`), with measured values in UCUM units only when the
//! slide's spacing is believable.

use dicom_core::header::{HasLength, Header};
use dicom_core::value::PrimitiveValue;
use dicom_core::{DataElement, Tag, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::{DefaultDicomObject, InMemDicomObject};

use crate::annotation::{Annotation, AnnotationKind, Measurement};
use crate::geometry::Vec3;
use crate::seg::color::{dicom_lab_to_srgb, srgb_to_dicom_lab};
use crate::seg::encode::{code_item, item, lo, non_blank, sequence, text};
use crate::seg::model::Code;
use crate::slide_measure::measure;
use crate::sr::codes;
use crate::study::InstanceMeta;
use crate::uid::generate_uid;
use crate::zone::{Zone, from_rings, keyhole};

/// Microscopy Bulk Simple Annotations Storage.
pub const ANN_SOP_CLASS: &str = uids::MICROSCOPY_BULK_SIMPLE_ANNOTATIONS_STORAGE;

/// Why an ANN could not be written or read.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum AnnError {
    #[error("aucune zone ni mesure à enregistrer")]
    Empty,
    #[error("ce n'est pas une annotation de microscopie DICOM")]
    NotAnn,
    #[error("DICOM : {0}")]
    Dicom(String),
    /// The configured UID root was refused (see `crate::uid`).
    #[error("{0}")]
    Uid(#[from] crate::uid::UidRootError),
}

/// Series of the ANN written.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AnnOptions {
    pub series_number: i32,
    pub series_description: String,
    /// Content creator (signed-in user), if known.
    pub creator: Option<String>,
    /// Institution Name (General Equipment): the `institutionName` of the
    /// viewer's configuration; not written when absent or blank.
    pub institution: Option<String>,
    /// `YYYYMMDD` and `HHMMSS`; the study's when empty.
    pub content_date: String,
    pub content_time: String,
}

/// An ANN instance ready to store.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedAnn {
    pub part10: Vec<u8>,
    pub series_uid: String,
    pub sop_uid: String,
    /// Zone UID → annotation group number.
    pub groups: Vec<(String, u16)>,
}

/// Zones and measurements read back from an ANN.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAnn {
    pub sop_uid: String,
    /// The image the coordinates refer to.
    pub referenced_sop_uid: String,
    /// Its series, when the ANN says (`ReferencedSeriesSequence`).
    pub referenced_series_uid: Option<String>,
    pub zones: Vec<Zone>,
    /// With `id` 0 and an empty `series_uid`, for the caller to fill.
    pub measures: Vec<Annotation>,
    /// Annotation groups that could not be read (3D, other graphic types).
    pub skipped: usize,
}

fn private(value: &str, meaning: &str) -> Code {
    Code::new(value, "99OXIDEVIEWER", meaning)
}

/// Category of the measurement groups.
fn measurement_category() -> Code {
    Code::new("121071", "DCM", "Finding")
}

/// Property type telling the measurement kind back on reading; `None` for
/// the kinds a slide does not offer (Cobb angle, polygon, freehand region,
/// polyline: zones are the slide's regions), which an ANN leaves out.
fn measurement_type(kind: AnnotationKind) -> Option<Code> {
    Some(match kind {
        AnnotationKind::Length => codes::length(),
        AnnotationKind::Angle => codes::angle(),
        AnnotationKind::EllipseRoi => Code::new("ELLIPSE", "99OXIDEVIEWER", "Ellipse area"),
        AnnotationKind::RectangleRoi => Code::new("RECTANGLE", "99OXIDEVIEWER", "Rectangle area"),
        AnnotationKind::Probe => private("PROBE", "Probe"),
        AnnotationKind::Arrow => private("ARROW", "Arrow"),
        AnnotationKind::CobbAngle
        | AnnotationKind::PolygonRoi
        | AnnotationKind::FreehandRoi
        | AnnotationKind::Polyline => return None,
    })
}

fn ucum(value: &str, meaning: &str) -> Code {
    Code::new(value, "UCUM", meaning)
}

fn floats(tag: Tag, values: &[f32]) -> DataElement<InMemDicomObject> {
    DataElement::new(
        tag,
        VR::OF,
        PrimitiveValue::F32(values.iter().copied().collect()),
    )
}

fn longs(tag: Tag, values: &[u32]) -> DataElement<InMemDicomObject> {
    DataElement::new(
        tag,
        VR::OL,
        PrimitiveValue::U32(values.iter().copied().collect()),
    )
}

fn number(tag: Tag, vr: VR, value: u32) -> DataElement<InMemDicomObject> {
    match vr {
        VR::US => DataElement::new(tag, vr, PrimitiveValue::from(value as u16)),
        _ => DataElement::new(tag, vr, PrimitiveValue::from(value)),
    }
}

/// One annotation group of `graphic` annotations, each a list of (col, row).
struct Group<'a> {
    uid: &'a str,
    label: &'a str,
    category: &'a Code,
    kind: &'a Code,
    color: Option<[u8; 3]>,
    graphic: &'static str,
    annotations: Vec<Vec<(f64, f64)>>,
    /// (concept, unit, value) for the single annotation of a measurement.
    measurement: Option<(Code, Code, f64)>,
}

fn group_item(group: &Group, number_in_sequence: u16) -> InMemDicomObject {
    let coordinates: Vec<f32> = group
        .annotations
        .iter()
        .flatten()
        .flat_map(|&(x, y)| [x as f32, y as f32])
        .collect();
    let mut elements = vec![
        number(
            tags::ANNOTATION_GROUP_NUMBER,
            VR::US,
            u32::from(number_in_sequence),
        ),
        text(tags::ANNOTATION_GROUP_UID, VR::UI, group.uid),
        lo(tags::ANNOTATION_GROUP_LABEL, group.label),
        text(tags::ANNOTATION_GROUP_GENERATION_TYPE, VR::CS, "MANUAL"),
        sequence(
            tags::ANNOTATION_PROPERTY_CATEGORY_CODE_SEQUENCE,
            vec![code_item(group.category)],
        ),
        sequence(
            tags::ANNOTATION_PROPERTY_TYPE_CODE_SEQUENCE,
            vec![code_item(group.kind)],
        ),
        number(
            tags::NUMBER_OF_ANNOTATIONS,
            VR::UL,
            group.annotations.len() as u32,
        ),
        text(tags::ANNOTATION_APPLIES_TO_ALL_OPTICAL_PATHS, VR::CS, "YES"),
        text(tags::GRAPHIC_TYPE, VR::CS, group.graphic),
        floats(tags::POINT_COORDINATES_DATA, &coordinates),
    ];
    if matches!(group.graphic, "POLYGON" | "POLYLINE") {
        // 1-based index of each annotation's first value (2 values per point).
        let mut start = 1u32;
        let indices: Vec<u32> = group
            .annotations
            .iter()
            .map(|a| {
                let first = start;
                start += 2 * a.len() as u32;
                first
            })
            .collect();
        elements.push(longs(tags::LONG_PRIMITIVE_POINT_INDEX_LIST, &indices));
    }
    if let Some(rgb) = group.color {
        let lab = srgb_to_dicom_lab(rgb);
        elements.push(DataElement::new(
            tags::RECOMMENDED_DISPLAY_CIE_LAB_VALUE,
            VR::US,
            PrimitiveValue::U16(lab.into_iter().collect()),
        ));
    }
    if let Some((concept, unit, value)) = &group.measurement {
        elements.push(sequence(
            tags::MEASUREMENTS_SEQUENCE,
            vec![item([
                sequence(tags::CONCEPT_NAME_CODE_SEQUENCE, vec![code_item(concept)]),
                sequence(tags::MEASUREMENT_UNITS_CODE_SEQUENCE, vec![code_item(unit)]),
                sequence(
                    tags::MEASUREMENT_VALUES_SEQUENCE,
                    vec![item([floats(
                        tags::FLOATING_POINT_VALUES,
                        &[*value as f32],
                    )])],
                ),
            ])],
        ));
    }
    item(elements)
}

/// Graphic of a measurement in the ANN.
fn measure_graphic(a: &Annotation) -> Option<(&'static str, Vec<(f64, f64)>)> {
    let p: Vec<(f64, f64)> = a.points.iter().map(|v| (v.x, v.y)).collect();
    Some(match (a.kind, p.as_slice()) {
        (AnnotationKind::Length | AnnotationKind::Arrow, [_, _]) => ("POLYLINE", p),
        (AnnotationKind::Angle, [_, _, _]) => ("POLYLINE", p),
        (AnnotationKind::Probe, [_]) => ("POINT", p),
        (AnnotationKind::RectangleRoi, [a, b]) => {
            let (x0, x1, y0, y1) = (a.0.min(b.0), a.0.max(b.0), a.1.min(b.1), a.1.max(b.1));
            ("RECTANGLE", vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)])
        }
        (AnnotationKind::EllipseRoi, [a, b]) => {
            let (cx, cy) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            let (rx, ry) = ((b.0 - a.0).abs() / 2.0, (b.1 - a.1).abs() / 2.0);
            let horizontal = [(cx - rx, cy), (cx + rx, cy)];
            let vertical = [(cx, cy - ry), (cx, cy + ry)];
            // Major axis first.
            let (major, minor) = if rx >= ry {
                (horizontal, vertical)
            } else {
                (vertical, horizontal)
            };
            ("ELLIPSE", vec![major[0], major[1], minor[0], minor[1]])
        }
        _ => return None,
    })
}

/// Measured value of a measurement for the ANN (UCUM), with a trusted
/// spacing only.
fn measured_value(a: &Annotation, spacing_mm: Option<f64>) -> Option<(Code, Code, f64)> {
    spacing_mm?;
    let points: Vec<(f64, f64)> = a.points.iter().map(|v| (v.x, v.y)).collect();
    match measure(a.kind, &points, spacing_mm) {
        Measurement::Length(mm) => Some((codes::length(), ucum("um", "micrometer"), mm * 1000.0)),
        Measurement::Angle(deg) => Some((codes::angle(), ucum("deg", "degree"), deg)),
        Measurement::Roi(s) => Some((
            codes::area(),
            ucum("um2", "square micrometer"),
            s.area_mm2 * 1e6,
        )),
        _ => None,
    }
}

/// Writes `zones` (empty ones left out) and `measures` of a slide as an ANN
/// referring to `source`, the first instance of the slide's base level.
pub fn encode_ann(
    zones: &[Zone],
    measures: &[Annotation],
    source: &InstanceMeta,
    spacing_mm: Option<f64>,
    options: &AnnOptions,
) -> Result<EncodedAnn, AnnError> {
    crate::uid::check_uid_root()?;
    let zone_groups: Vec<Group> = zones
        .iter()
        .filter(|z| !z.geometry.is_empty())
        .map(|z| Group {
            uid: &z.uid,
            label: &z.label,
            category: &z.category,
            kind: &z.kind,
            color: Some(z.color),
            graphic: "POLYGON",
            annotations: z.geometry.0.iter().map(keyhole).collect(),
            measurement: None,
        })
        .collect();
    let measure_uids: Vec<String> = measures.iter().map(|_| generate_uid()).collect();
    let category = measurement_category();
    let kinds: Vec<Option<Code>> = measures.iter().map(|m| measurement_type(m.kind)).collect();
    let measure_groups: Vec<Group> = measures
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let kind = kinds[i].as_ref()?;
            let (graphic, points) = measure_graphic(m)?;
            Some(Group {
                uid: &measure_uids[i],
                label: &m.label,
                category: &category,
                kind,
                color: None,
                graphic,
                annotations: vec![points],
                measurement: measured_value(m, spacing_mm),
            })
        })
        .collect();
    if zone_groups.is_empty() && measure_groups.is_empty() {
        return Err(AnnError::Empty);
    }
    let groups: Vec<(String, u16)> = zone_groups
        .iter()
        .enumerate()
        .map(|(i, g)| (g.uid.to_owned(), i as u16 + 1))
        .collect();
    let group_items: Vec<InMemDicomObject> = zone_groups
        .iter()
        .chain(&measure_groups)
        .enumerate()
        .map(|(i, g)| group_item(g, i as u16 + 1))
        .collect();

    let src = |tag| source.raw.str(tag).unwrap_or_default();
    let series_uid = generate_uid();
    let sop_uid = generate_uid();
    let date = if options.content_date.is_empty() {
        src(tags::STUDY_DATE)
    } else {
        options.content_date.clone()
    };
    let time = if options.content_time.is_empty() {
        src(tags::STUDY_TIME)
    } else {
        options.content_time.clone()
    };
    // DICOM person name (`Family^Given`), empty when unknown (type 2).
    let creator = options
        .creator
        .as_deref()
        .and_then(crate::person::dicom_person_name)
        .unwrap_or_default();
    // Specimen of the slide (Specimen module, as highdicom copies it).
    let specimens: Vec<InMemDicomObject> = source
        .raw
        .sequence(tags::SPECIMEN_DESCRIPTION_SEQUENCE)
        .iter()
        .filter_map(|s| {
            Some(item([
                lo(
                    tags::SPECIMEN_IDENTIFIER,
                    &s.str(tags::SPECIMEN_IDENTIFIER)?,
                ),
                text(tags::SPECIMEN_UID, VR::UI, &s.str(tags::SPECIMEN_UID)?),
                sequence(tags::ISSUER_OF_THE_SPECIMEN_IDENTIFIER_SEQUENCE, Vec::new()),
                sequence(tags::SPECIMEN_PREPARATION_SEQUENCE, Vec::new()),
            ]))
        })
        .collect();
    let mut elements = vec![
        text(tags::SPECIFIC_CHARACTER_SET, VR::CS, "ISO_IR 192"),
        text(tags::SOP_CLASS_UID, VR::UI, ANN_SOP_CLASS),
        text(tags::SOP_INSTANCE_UID, VR::UI, &sop_uid),
        text(tags::STUDY_DATE, VR::DA, &src(tags::STUDY_DATE)),
        text(tags::SERIES_DATE, VR::DA, &date),
        text(tags::CONTENT_DATE, VR::DA, &date),
        text(tags::STUDY_TIME, VR::TM, &src(tags::STUDY_TIME)),
        text(tags::SERIES_TIME, VR::TM, &time),
        text(tags::CONTENT_TIME, VR::TM, &time),
        text(tags::ACCESSION_NUMBER, VR::SH, &src(tags::ACCESSION_NUMBER)),
        text(tags::MODALITY, VR::CS, "ANN"),
        text(tags::MANUFACTURER, VR::LO, "OxideViewer"),
        text(
            tags::REFERRING_PHYSICIAN_NAME,
            VR::PN,
            &src(tags::REFERRING_PHYSICIAN_NAME),
        ),
        lo(tags::STUDY_DESCRIPTION, &src(tags::STUDY_DESCRIPTION)),
        lo(tags::SERIES_DESCRIPTION, &options.series_description),
        text(tags::MANUFACTURER_MODEL_NAME, VR::LO, "OxideViewer"),
        sequence(
            tags::REFERENCED_SERIES_SEQUENCE,
            vec![item([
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
            ])],
        ),
        sequence(
            tags::REFERENCED_IMAGE_SEQUENCE,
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
        text(tags::PATIENT_NAME, VR::PN, &src(tags::PATIENT_NAME)),
        text(tags::PATIENT_ID, VR::LO, &src(tags::PATIENT_ID)),
        text(
            tags::PATIENT_BIRTH_DATE,
            VR::DA,
            &src(tags::PATIENT_BIRTH_DATE),
        ),
        text(tags::PATIENT_SEX, VR::CS, &src(tags::PATIENT_SEX)),
        text(tags::DEVICE_SERIAL_NUMBER, VR::LO, "0"),
        text(tags::SOFTWARE_VERSIONS, VR::LO, env!("CARGO_PKG_VERSION")),
        text(tags::STUDY_INSTANCE_UID, VR::UI, &source.study_uid),
        text(tags::SERIES_INSTANCE_UID, VR::UI, &series_uid),
        text(tags::STUDY_ID, VR::SH, &src(tags::STUDY_ID)),
        text(
            tags::SERIES_NUMBER,
            VR::IS,
            &options.series_number.to_string(),
        ),
        text(tags::INSTANCE_NUMBER, VR::IS, "1"),
        lo(tags::CONTAINER_IDENTIFIER, &src(tags::CONTAINER_IDENTIFIER)),
        sequence(
            tags::ISSUER_OF_THE_CONTAINER_IDENTIFIER_SEQUENCE,
            Vec::new(),
        ),
        sequence(tags::CONTAINER_TYPE_CODE_SEQUENCE, Vec::new()),
        sequence(tags::SPECIMEN_DESCRIPTION_SEQUENCE, specimens),
        text(tags::CONTENT_LABEL, VR::CS, "ANNOTATIONS"),
        lo(tags::CONTENT_DESCRIPTION, &options.series_description),
        text(tags::CONTENT_CREATOR_NAME, VR::PN, &creator),
        text(tags::ANNOTATION_COORDINATE_TYPE, VR::CS, "2D"),
        text(tags::PIXEL_ORIGIN_INTERPRETATION, VR::CS, "VOLUME"),
        sequence(tags::ANNOTATION_GROUP_SEQUENCE, group_items),
    ];
    if let Some(institution) = non_blank(options.institution.as_deref()) {
        elements.push(lo(tags::INSTITUTION_NAME, institution));
    }
    elements.retain(|e| !e.is_empty() || e.vr() == VR::SQ || is_type2(e.tag()));
    let obj = InMemDicomObject::from_element_iter(elements);
    let file = obj
        .with_meta(crate::part10::file_meta(uids::EXPLICIT_VR_LITTLE_ENDIAN))
        .map_err(|e| AnnError::Dicom(e.to_string()))?;
    let mut part10 = Vec::new();
    file.write_all(&mut part10)
        .map_err(|e| AnnError::Dicom(e.to_string()))?;
    Ok(EncodedAnn {
        part10,
        series_uid,
        sop_uid,
        groups,
    })
}

/// Type 2 attributes, written even when empty.
fn is_type2(tag: Tag) -> bool {
    [
        tags::STUDY_DATE,
        tags::STUDY_TIME,
        tags::ACCESSION_NUMBER,
        tags::REFERRING_PHYSICIAN_NAME,
        tags::PATIENT_NAME,
        tags::PATIENT_ID,
        tags::PATIENT_BIRTH_DATE,
        tags::PATIENT_SEX,
        tags::STUDY_ID,
        tags::CONTAINER_IDENTIFIER,
        tags::CONTENT_CREATOR_NAME,
        tags::CONTENT_DESCRIPTION,
    ]
    .contains(&tag)
}

fn parse(part10: &[u8]) -> Result<DefaultDicomObject, AnnError> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_depth(body, crate::depth::MAX_SEQUENCE_DEPTH)
        .map_err(|e| AnnError::Dicom(e.to_string()))?;
    dicom_object::from_reader(body).map_err(|e| AnnError::Dicom(e.to_string()))
}

fn read_text(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let value = obj.element(tag).ok()?.to_str().ok()?;
    Some(value.trim_end_matches(['\0', ' ']).to_string())
}

fn read_items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
    obj.element(tag).ok().and_then(|e| e.items()).unwrap_or(&[])
}

fn read_code(obj: &InMemDicomObject, tag: Tag) -> Option<Code> {
    let c = read_items(obj, tag).first()?;
    Some(Code {
        value: read_text(c, tags::CODE_VALUE)?,
        scheme: read_text(c, tags::CODING_SCHEME_DESIGNATOR).unwrap_or_default(),
        meaning: read_text(c, tags::CODE_MEANING).unwrap_or_default(),
    })
}

/// UID of the image an ANN refers to (`ReferencedImageSequence`).
pub fn referenced_image_uid(part10: &[u8]) -> Option<String> {
    let obj = parse(part10).ok()?;
    read_items(&obj, tags::REFERENCED_IMAGE_SEQUENCE)
        .first()
        .and_then(|r| read_text(r, tags::REFERENCED_SOP_INSTANCE_UID))
}

/// Points of each annotation of a group, or `None` for what this viewer
/// does not read.
fn group_annotations(g: &InMemDicomObject, graphic: &str) -> Option<Vec<Vec<(f64, f64)>>> {
    let coordinates: Vec<f64> = match g.element(tags::POINT_COORDINATES_DATA) {
        Ok(e) => e
            .to_multi_float32()
            .ok()?
            .into_iter()
            .map(f64::from)
            .collect(),
        Err(_) => g
            .element(tags::DOUBLE_POINT_COORDINATES_DATA)
            .ok()?
            .to_multi_float64()
            .ok()?,
    };
    let points: Vec<(f64, f64)> = coordinates
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| (c[0], c[1]))
        .collect();
    let count = read_text(g, tags::NUMBER_OF_ANNOTATIONS)?
        .parse::<usize>()
        .ok()?;
    match graphic {
        "POINT" => Some(points.into_iter().map(|p| vec![p]).collect()),
        "RECTANGLE" | "ELLIPSE" => Some(points.chunks(4).map(<[_]>::to_vec).collect()),
        "POLYGON" | "POLYLINE" => {
            let starts: Vec<usize> = g
                .element(tags::LONG_PRIMITIVE_POINT_INDEX_LIST)
                .ok()?
                .to_multi_int::<i64>()
                .ok()?
                .into_iter()
                .map(|i| (i.max(1) as usize - 1) / 2)
                .collect();
            if starts.len() != count {
                return None;
            }
            Some(
                starts
                    .iter()
                    .enumerate()
                    .map(|(i, &s)| {
                        // Starts should increase; one that does not yields
                        // an empty annotation rather than a reversed range.
                        let len = points.len();
                        let end = starts.get(i + 1).copied().unwrap_or(len);
                        points[s.min(len)..end.max(s).min(len)].to_vec()
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

/// Measurement kind of a non-polygon group.
fn measure_kind(graphic: &str, kind: Option<&Code>, points: usize) -> Option<AnnotationKind> {
    let is = |value: &str| kind.is_some_and(|k| k.value == value);
    Some(match (graphic, points) {
        ("POLYLINE", 2) if is("ARROW") => AnnotationKind::Arrow,
        ("POLYLINE", 2) => AnnotationKind::Length,
        ("POLYLINE", 3) => AnnotationKind::Angle,
        ("POINT", 1) => AnnotationKind::Probe,
        ("RECTANGLE", 4) => AnnotationKind::RectangleRoi,
        ("ELLIPSE", 4) => AnnotationKind::EllipseRoi,
        _ => return None,
    })
}

/// Our two-point form of a rectangle or ellipse: bounding box corners.
fn bounding_corners(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let (mut lo, mut hi) = (points[0], points[0]);
    for &(x, y) in points {
        lo = (lo.0.min(x), lo.1.min(y));
        hi = (hi.0.max(x), hi.1.max(y));
    }
    vec![lo, hi]
}

/// Reads zones (polygon groups) and measurements (other groups) of an ANN.
pub fn decode_ann(part10: &[u8]) -> Result<DecodedAnn, AnnError> {
    let obj = parse(part10)?;
    if read_text(&obj, tags::SOP_CLASS_UID).as_deref() != Some(ANN_SOP_CLASS) {
        return Err(AnnError::NotAnn);
    }
    let referenced_sop_uid = read_items(&obj, tags::REFERENCED_IMAGE_SEQUENCE)
        .first()
        .and_then(|r| read_text(r, tags::REFERENCED_SOP_INSTANCE_UID))
        .unwrap_or_default();
    let groups = read_items(&obj, tags::ANNOTATION_GROUP_SEQUENCE);
    let two_d = read_text(&obj, tags::ANNOTATION_COORDINATE_TYPE).as_deref() == Some("2D");
    let (mut zones, mut measures, mut skipped) = (Vec::new(), Vec::new(), 0);
    for g in groups {
        let graphic = read_text(g, tags::GRAPHIC_TYPE).unwrap_or_default();
        let annotations = two_d.then(|| group_annotations(g, &graphic)).flatten();
        let Some(annotations) = annotations else {
            skipped += 1;
            continue;
        };
        let label = read_text(g, tags::ANNOTATION_GROUP_LABEL).unwrap_or_default();
        let kind_code = read_code(g, tags::ANNOTATION_PROPERTY_TYPE_CODE_SEQUENCE);
        if graphic == "POLYGON" {
            let color = g
                .element(tags::RECOMMENDED_DISPLAY_CIE_LAB_VALUE)
                .ok()
                .and_then(|e| e.to_multi_int::<u16>().ok())
                .filter(|v| v.len() == 3)
                .map(|v| dicom_lab_to_srgb([v[0], v[1], v[2]]))
                .unwrap_or([255, 0, 0]);
            zones.push(Zone {
                uid: read_text(g, tags::ANNOTATION_GROUP_UID).unwrap_or_else(generate_uid),
                label,
                color,
                category: read_code(g, tags::ANNOTATION_PROPERTY_CATEGORY_CODE_SEQUENCE)
                    .unwrap_or_else(Code::tissue),
                kind: kind_code.unwrap_or_else(Code::tissue),
                visible: true,
                locked: false,
                geometry: from_rings(&annotations),
            });
            continue;
        }
        for points in annotations {
            let Some(kind) = measure_kind(&graphic, kind_code.as_ref(), points.len()) else {
                skipped += 1;
                continue;
            };
            let points = match kind {
                AnnotationKind::RectangleRoi | AnnotationKind::EllipseRoi => {
                    bounding_corners(&points)
                }
                _ => points,
            };
            measures.push(Annotation {
                id: 0,
                kind,
                series_uid: String::new(),
                sop_uid: referenced_sop_uid.clone(),
                frame: 1,
                slice: 0,
                points: points.iter().map(|&(x, y)| Vec3::new(x, y, 0.0)).collect(),
                label: label.clone(),
                ..Default::default()
            });
        }
    }
    let referenced_series_uid = read_items(&obj, tags::REFERENCED_SERIES_SEQUENCE)
        .iter()
        .find(|s| {
            read_items(s, tags::REFERENCED_INSTANCE_SEQUENCE)
                .iter()
                .any(|i| {
                    read_text(i, tags::REFERENCED_SOP_INSTANCE_UID).as_deref()
                        == Some(&referenced_sop_uid)
                })
        })
        .and_then(|s| read_text(s, tags::SERIES_INSTANCE_UID));
    Ok(DecodedAnn {
        sop_uid: read_text(&obj, tags::SOP_INSTANCE_UID).unwrap_or_default(),
        referenced_series_uid,
        referenced_sop_uid,
        zones,
        measures,
        skipped,
    })
}

/// Zones without geometry are not written: whether anything would be.
pub fn has_content(zones: &[Zone], measures: &[Annotation]) -> bool {
    zones.iter().any(|z| !z.geometry.is_empty()) || !measures.is_empty()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::zone::{MultiPolygon, Polygon, capsule, difference, union};
    use serde_json::json;

    pub(crate) fn source() -> InstanceMeta {
        let v = json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
            "00080018": {"vr": "UI", "Value": ["1.2.3.4.5"]},
            "00080016": {"vr": "UI", "Value": [crate::wsi::VL_WSI_SOP_CLASS]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Slide^Patient"}]},
            "00100020": {"vr": "LO", "Value": ["PID-1"]},
            "00080020": {"vr": "DA", "Value": ["20261030"]},
            "00080030": {"vr": "TM", "Value": ["120000"]},
            "00400512": {"vr": "LO", "Value": ["SLIDE-42"]},
            "00400560": {"vr": "SQ", "Value": [{
                "00400551": {"vr": "LO", "Value": ["SPECIMEN-1"]},
                "00400554": {"vr": "UI", "Value": ["1.2.3.9"]}
            }]}
        });
        InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Polygon {
        Polygon {
            exterior: vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)],
            holes: Vec::new(),
        }
    }

    pub(crate) fn zones() -> Vec<Zone> {
        let mut a = Zone::new("Tumeur", [200, 30, 40]);
        a.kind = Code::new("108369006", "SCT", "Neoplasm");
        a.geometry = union(
            &union(&MultiPolygon::default(), &rect(100.0, 100.0, 300.0, 200.0)),
            &rect(500.0, 100.0, 600.0, 400.0),
        );
        let mut b = Zone::new("Stroma", [20, 180, 60]);
        b.geometry = difference(
            &union(
                &MultiPolygon::default(),
                &rect(1000.0, 1000.0, 1400.0, 1400.0),
            ),
            &capsule((1200.0, 1200.0), (1200.0, 1200.0), 50.0),
        );
        vec![a, b]
    }

    fn annotation(kind: AnnotationKind, points: &[(f64, f64)], label: &str) -> Annotation {
        Annotation {
            id: 0,
            kind,
            series_uid: String::new(),
            sop_uid: "1.2.3.4.5".into(),
            frame: 1,
            slice: 0,
            points: points.iter().map(|&(x, y)| Vec3::new(x, y, 0.0)).collect(),
            label: label.into(),
            ..Default::default()
        }
    }

    pub(crate) fn measures() -> Vec<Annotation> {
        vec![
            annotation(AnnotationKind::Length, &[(0.0, 0.0), (1400.0, 0.0)], "L"),
            annotation(
                AnnotationKind::Angle,
                &[(10.0, 0.0), (0.0, 0.0), (0.0, 7.0)],
                "A",
            ),
            annotation(
                AnnotationKind::EllipseRoi,
                &[(100.0, 100.0), (2100.0, 1100.0)],
                "E",
            ),
            annotation(
                AnnotationKind::RectangleRoi,
                &[(10.0, 10.0), (210.0, 110.0)],
                "R",
            ),
            annotation(AnnotationKind::Probe, &[(42.5, 17.25)], "P"),
            annotation(
                AnnotationKind::Arrow,
                &[(5.0, 5.0), (50.0, 80.0)],
                "Regarder ici",
            ),
        ]
    }

    fn options() -> AnnOptions {
        AnnOptions {
            series_number: 9001,
            series_description: "Zones".into(),
            creator: Some("Dr^Path".into()),
            ..AnnOptions::default()
        }
    }

    fn open(bytes: &[u8]) -> DefaultDicomObject {
        parse(bytes).unwrap()
    }

    #[test]
    fn zones_round_trip() {
        let zones = zones();
        let encoded = encode_ann(&zones, &[], &source(), Some(0.00025), &options()).unwrap();
        assert_eq!(
            encoded.groups,
            vec![(zones[0].uid.clone(), 1), (zones[1].uid.clone(), 2)]
        );
        let decoded = decode_ann(&encoded.part10).unwrap();
        assert_eq!(decoded.sop_uid, encoded.sop_uid);
        assert_eq!(decoded.referenced_sop_uid, "1.2.3.4.5");
        assert_eq!(decoded.referenced_series_uid.as_deref(), Some("1.2.3.4"));
        assert_eq!(decoded.zones.len(), 2);
        for (a, b) in zones.iter().zip(&decoded.zones) {
            assert_eq!(
                (&a.uid, &a.label, &a.kind, &a.category),
                (&b.uid, &b.label, &b.kind, &b.category)
            );
            assert!(
                a.color.iter().zip(b.color).all(|(x, y)| x.abs_diff(y) <= 1),
                "{:?} {:?}",
                a.color,
                b.color
            );
            assert_eq!(a.geometry.0.len(), b.geometry.0.len());
            assert!((a.geometry.area() - b.geometry.area()).abs() < 1e-3 * a.geometry.area());
        }
        assert_eq!(decoded.skipped, 0);
    }

    #[test]
    fn hole_survives_ann_round_trip() {
        let zones = zones();
        let decoded = decode_ann(
            &encode_ann(&zones, &[], &source(), None, &options())
                .unwrap()
                .part10,
        )
        .unwrap();
        let holed = &decoded.zones[1].geometry;
        assert_eq!(holed.0.len(), 1);
        assert_eq!(holed.0[0].holes.len(), 1);
        assert!(!holed.contains((1200.0, 1200.0)));
        assert!(holed.contains((1010.0, 1010.0)));
    }

    #[test]
    fn measures_round_trip() {
        let measures = measures();
        let decoded = decode_ann(
            &encode_ann(&[], &measures, &source(), Some(0.00025), &options())
                .unwrap()
                .part10,
        )
        .unwrap();
        assert_eq!(decoded.measures.len(), 6);
        for (a, b) in measures.iter().zip(&decoded.measures) {
            assert_eq!((a.kind, &a.label), (b.kind, &b.label));
            assert_eq!(a.points.len(), b.points.len());
            for (p, q) in a.points.iter().zip(&b.points) {
                assert!(
                    (p.x - q.x).abs() < 1e-3 && (p.y - q.y).abs() < 1e-3,
                    "{a:?} {b:?}"
                );
            }
        }
    }

    #[test]
    fn kinds_a_slide_does_not_offer_are_left_out() {
        let mut measures = measures();
        measures.push(annotation(
            AnnotationKind::PolygonRoi,
            &[(0.0, 0.0), (10.0, 0.0), (5.0, 9.0)],
            "Polygone",
        ));
        measures.push(annotation(
            AnnotationKind::CobbAngle,
            &[(0.0, 0.0), (10.0, 0.0), (0.0, 5.0), (10.0, 9.0)],
            "Cobb",
        ));
        let decoded = decode_ann(
            &encode_ann(&[], &measures, &source(), Some(0.00025), &options())
                .unwrap()
                .part10,
        )
        .unwrap();
        assert_eq!(decoded.measures.len(), 6);
        assert!(
            decoded
                .measures
                .iter()
                .all(|m| m.label != "Polygone" && m.label != "Cobb")
        );
        // Nothing else to write: an empty ANN is refused as before.
        assert!(matches!(
            encode_ann(&[], &measures[6..], &source(), None, &options()),
            Err(AnnError::Empty)
        ));
    }

    fn group_measurement(part10: &[u8], index: usize) -> Option<(String, f32)> {
        let obj = open(part10);
        let g = &read_items(&obj, tags::ANNOTATION_GROUP_SEQUENCE)[index];
        let m = read_items(g, tags::MEASUREMENTS_SEQUENCE).first()?;
        let unit = read_code(m, tags::MEASUREMENT_UNITS_CODE_SEQUENCE)?.value;
        let values = read_items(m, tags::MEASUREMENT_VALUES_SEQUENCE)[0]
            .element(tags::FLOATING_POINT_VALUES)
            .unwrap()
            .to_multi_float32()
            .unwrap();
        Some((unit, values[0]))
    }

    #[test]
    fn ann_has_measurement_values_with_trusted_spacing() {
        let encoded = encode_ann(&[], &measures(), &source(), Some(0.00025), &options()).unwrap();
        let (unit, value) = group_measurement(&encoded.part10, 0).unwrap();
        assert_eq!(unit, "um");
        assert!((value - 350.0).abs() < 1e-3);
        assert_eq!(group_measurement(&encoded.part10, 1).unwrap().0, "deg");
        let (unit, area) = group_measurement(&encoded.part10, 3).unwrap();
        assert_eq!(unit, "um2");
        assert!((area - 200.0 * 100.0 * 0.0625).abs() < 1e-2, "{area}");
        assert_eq!(group_measurement(&encoded.part10, 4), None); // probe
    }

    #[test]
    fn ann_without_spacing_has_no_measurement_values() {
        let encoded = encode_ann(&[], &measures(), &source(), None, &options()).unwrap();
        assert!((0..6).all(|i| group_measurement(&encoded.part10, i).is_none()));
    }

    #[test]
    fn empty_zones_are_not_encoded() {
        let mut zones = zones();
        zones.push(Zone::new("Vide", [0, 0, 0]));
        let encoded = encode_ann(&zones, &[], &source(), None, &options()).unwrap();
        assert_eq!(encoded.groups.len(), 2);
        assert_eq!(
            encode_ann(
                &[Zone::new("Vide", [0, 0, 0])],
                &[],
                &source(),
                None,
                &options()
            ),
            Err(AnnError::Empty)
        );
        assert!(!has_content(&[Zone::new("Vide", [0, 0, 0])], &[]));
    }

    #[test]
    fn ann_is_2d_without_frame_of_reference() {
        let encoded = encode_ann(&zones(), &[], &source(), None, &options()).unwrap();
        let obj = open(&encoded.part10);
        assert_eq!(
            read_text(&obj, tags::ANNOTATION_COORDINATE_TYPE).as_deref(),
            Some("2D")
        );
        assert_eq!(read_text(&obj, tags::MODALITY).as_deref(), Some("ANN"));
        assert!(obj.element(tags::FRAME_OF_REFERENCE_UID).is_err());
        assert_eq!(
            referenced_image_uid(&encoded.part10).as_deref(),
            Some("1.2.3.4.5")
        );
        // Polygons do not repeat their first point.
        let g = &read_items(&obj, tags::ANNOTATION_GROUP_SEQUENCE)[0];
        let c = g
            .element(tags::POINT_COORDINATES_DATA)
            .unwrap()
            .to_multi_float32()
            .unwrap();
        assert_ne!((c[0], c[1]), (c[c.len() - 2], c[c.len() - 1]));
    }

    #[test]
    fn copies_patient_study_and_container() {
        let obj = open(
            &encode_ann(&zones(), &[], &source(), None, &options())
                .unwrap()
                .part10,
        );
        assert_eq!(read_text(&obj, tags::PATIENT_ID).as_deref(), Some("PID-1"));
        assert_eq!(
            read_text(&obj, tags::STUDY_INSTANCE_UID).as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            read_text(&obj, tags::CONTAINER_IDENTIFIER).as_deref(),
            Some("SLIDE-42")
        );
        let specimen = &read_items(&obj, tags::SPECIMEN_DESCRIPTION_SEQUENCE)[0];
        assert_eq!(
            read_text(specimen, tags::SPECIMEN_UID).as_deref(),
            Some("1.2.3.9")
        );
        assert_eq!(
            read_text(&obj, tags::CONTENT_CREATOR_NAME).as_deref(),
            Some("Dr^Path")
        );
        assert_eq!(read_text(&obj, tags::INSTITUTION_NAME), None);
        let configured = AnnOptions {
            institution: Some("Hôpital Exemple".into()),
            creator: Some("Jeanne Dupont".into()),
            ..options()
        };
        let obj = open(
            &encode_ann(&zones(), &[], &source(), None, &configured)
                .unwrap()
                .part10,
        );
        assert_eq!(
            read_text(&obj, tags::INSTITUTION_NAME).as_deref(),
            Some("Hôpital Exemple")
        );
        assert_eq!(
            read_text(&obj, tags::CONTENT_CREATOR_NAME).as_deref(),
            Some("Dupont^Jeanne")
        );
    }

    #[test]
    fn non_increasing_point_indices_do_not_panic() {
        let encoded = encode_ann(&zones(), &measures(), &source(), None, &options()).unwrap();
        let mut obj = open(&encoded.part10);
        // The first group (two polygons) with its second start before its first.
        let mut groups = read_items(&obj, tags::ANNOTATION_GROUP_SEQUENCE).to_vec();
        let starts = groups[0]
            .element(tags::LONG_PRIMITIVE_POINT_INDEX_LIST)
            .unwrap()
            .to_multi_int::<u32>()
            .unwrap();
        assert_eq!(starts.len(), 2);
        groups[0].put(longs(
            tags::LONG_PRIMITIVE_POINT_INDEX_LIST,
            &[starts[1], 1],
        ));
        obj.put(sequence(tags::ANNOTATION_GROUP_SEQUENCE, groups));
        let mut bytes = Vec::new();
        obj.write_all(&mut bytes).unwrap();
        let decoded = decode_ann(&bytes).unwrap();
        assert_eq!(decoded.zones.len(), 2);
        assert_eq!(decoded.measures.len(), 6);
    }

    #[test]
    fn unknown_graphic_types_are_skipped() {
        let encoded = encode_ann(&zones(), &measures(), &source(), None, &options()).unwrap();
        let mut obj = open(&encoded.part10);
        // Make the first group an unsupported graphic type.
        let mut groups = read_items(&obj, tags::ANNOTATION_GROUP_SEQUENCE).to_vec();
        groups[0].put(text(tags::GRAPHIC_TYPE, VR::CS, "CURVE"));
        obj.put(sequence(tags::ANNOTATION_GROUP_SEQUENCE, groups));
        let mut bytes = Vec::new();
        obj.write_all(&mut bytes).unwrap();
        let decoded = decode_ann(&bytes).unwrap();
        assert_eq!(decoded.skipped, 1);
        assert_eq!(decoded.zones.len(), 1);
        assert_eq!(decoded.measures.len(), 6);
        assert!(
            decode_ann(b"not dicom")
                .unwrap_err()
                .to_string()
                .starts_with("DICOM")
        );
    }
}
