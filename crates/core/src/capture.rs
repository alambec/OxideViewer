//! Images made of what the viewer shows, for the key images of views no stored instance
//! holds: an MPR plane (straight or oblique) or a slab is written as a derived image of its
//! source's modality, with its values and geometry (`DERIVED\SECONDARY\REFORMATTED`), a 3D
//! view or a whole slide as a Secondary Capture of its pixels. Both go in the study of their
//! source, whose patient and study attributes they copy, in a series of their own; a Key
//! Object Selection then references them as any image.
//!
//! The class follows the source: a CT plane stays a CT image (its values rescaled to
//! 16 bits, `RescaleType` HU), an MR plane an MR image when its values are integers of 16
//! bits (the MR IOD has no rescale; its acquisition attributes are copied); any other plane
//! (PET, dose…) is a grey Secondary Capture whose Modality LUT gives back its values, its
//! plane and frame of reference written as attributes of the standard extended SOP class.

use dicom_core::header::HasLength;
use dicom_core::value::PrimitiveValue;
use dicom_core::{DataElement, Tag, VR};
use dicom_dictionary_std::{tags, uids};

use crate::geometry::ImagePlane;
use crate::seg::encode::{Element, decimals, format_ds, lo, shorts, text};
use crate::sr::encode::{DocumentHeader, content_date_time, document_header, write_part10};
use crate::study::InstanceMeta;
use crate::uid::generate_uid;

/// Series number of the images made for key images (the KOS are 405).
pub const CAPTURE_SERIES_NUMBER: i32 = 406;

/// The largest image written (pixels per side).
pub const MAX_CAPTURE_SIDE: u32 = 4096;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    #[error("image vide ou de plus de {MAX_CAPTURE_SIDE} pixels de côté")]
    BadSize,
    #[error("{0} valeurs pour {1} pixels")]
    BadLength(usize, usize),
    #[error("aucune valeur finie dans l'image")]
    NoValue,
    #[error("racine d'UID refusée : {0}")]
    UidRoot(String),
    #[error("DICOM : {0}")]
    Dicom(String),
}

/// Descriptive attributes of an image made for a key image.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptureOptions {
    /// Series of the image: the same for every image of one save. Empty: a new series (its
    /// UID in [`EncodedCapture::series_uid`]).
    pub series_uid: String,
    pub series_number: i32,
    pub series_description: String,
    /// 1..n within the series.
    pub instance_number: i32,
    /// `YYYYMMDD` / `HHMMSS`; empty means the source study date and time.
    pub content_date: String,
    pub content_time: String,
    pub institution: Option<String>,
    /// Derivation Description: what was shown (« MPR oblique de la série 1, MIP 10 mm »).
    pub derivation: String,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        CaptureOptions {
            series_uid: String::new(),
            series_number: CAPTURE_SERIES_NUMBER,
            series_description: "Images clés reconstruites".into(),
            instance_number: 1,
            content_date: String::new(),
            content_time: String::new(),
            institution: None,
            derivation: String::new(),
        }
    }
}

/// How the planes of a slab were combined, the fourth value of Image Type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Projection {
    Maximum,
    Minimum,
    Mean,
}

impl Projection {
    fn image_type(self) -> &'static str {
        match self {
            Projection::Maximum => "MIP",
            Projection::Minimum => "MINIP",
            Projection::Mean => "AVERAGE",
        }
    }
}

/// A plane of modality values in the frame of reference of its source series.
#[derive(Debug, Clone, Copy)]
pub struct Reformatted<'a> {
    pub cols: u32,
    pub rows: u32,
    /// Row by row; a value that is not finite (outside the volume) is written as the
    /// smallest one.
    pub values: &'a [f32],
    /// Position, orientation and spacing of the image.
    pub plane: ImagePlane,
    /// Thickness of the slab, else of the plane (mm).
    pub thickness: Option<f64>,
    pub projection: Option<Projection>,
    /// Window shown (centre, width), written as the image's.
    pub window: Option<(f64, f64)>,
}

/// An image written for a key image.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedCapture {
    pub part10: Vec<u8>,
    pub series_uid: String,
    pub sop_uid: String,
    pub sop_class_uid: String,
    pub modality: String,
}

/// How a plane's values are stored on 16 bits: `value = stored × slope + intercept`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rescale {
    slope: f64,
    intercept: f64,
    signed: bool,
    /// The smallest finite value, written in place of the others.
    floor: f32,
}

impl Rescale {
    /// Integers of 16 bits are stored as they are (signed when one is negative); any other
    /// range is spread over the 65 536 unsigned levels.
    fn of(values: &[f32]) -> Result<Rescale, CaptureError> {
        let finite = values.iter().copied().filter(|v| v.is_finite());
        let (lo, hi) = finite.fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(v), hi.max(v))
        });
        if lo > hi {
            return Err(CaptureError::NoValue);
        }
        let integral = values
            .iter()
            .filter(|v| v.is_finite())
            .all(|v| (v - v.round()).abs() < 1e-3);
        let (lo, hi) = (f64::from(lo), f64::from(hi));
        if integral && lo >= f64::from(i16::MIN) && hi <= f64::from(i16::MAX) {
            return Ok(Rescale {
                slope: 1.0,
                intercept: 0.0,
                signed: lo < 0.0,
                floor: lo as f32,
            });
        }
        if integral && lo >= 0.0 && hi <= f64::from(u16::MAX) {
            return Ok(Rescale {
                slope: 1.0,
                intercept: 0.0,
                signed: false,
                floor: lo as f32,
            });
        }
        let slope = if hi > lo {
            // Written as a DS of 16 characters: the levels are those of the written slope.
            format_ds((hi - lo) / f64::from(u16::MAX))
                .parse::<f64>()
                .unwrap_or(1.0)
        } else {
            1.0
        };
        Ok(Rescale {
            slope,
            intercept: format_ds(lo).parse::<f64>().unwrap_or(lo),
            signed: false,
            floor: lo as f32,
        })
    }

    fn is_identity(self) -> bool {
        self.slope == 1.0 && self.intercept == 0.0
    }

    /// The 16-bit samples of `values` (little endian), the non-finite ones at the bottom.
    fn samples(self, values: &[f32]) -> Vec<u8> {
        let (min, max) = if self.signed {
            (f64::from(i16::MIN), f64::from(i16::MAX))
        } else {
            (0.0, f64::from(u16::MAX))
        };
        let mut out = Vec::with_capacity(values.len() * 2);
        for &v in values {
            let v = if v.is_finite() { v } else { self.floor };
            let stored = ((f64::from(v) - self.intercept) / self.slope)
                .round()
                .clamp(min, max);
            let bits: u16 = if self.signed {
                (stored as i16) as u16
            } else {
                stored as u16
            };
            out.extend_from_slice(&bits.to_le_bytes());
        }
        out
    }
}

/// The class an image made from a plane of `source` takes, and its modality: CT and MR (when
/// its values are 16-bit integers) keep theirs, any other is a Secondary Capture.
fn reformatted_class(source: &InstanceMeta, rescale: Rescale) -> (&'static str, String) {
    let modality = source
        .raw
        .str(tags::MODALITY)
        .map(|m| m.trim().to_ascii_uppercase())
        .unwrap_or_default();
    match modality.as_str() {
        "CT" => (uids::CT_IMAGE_STORAGE, modality),
        "MR" if rescale.is_identity() => (uids::MR_IMAGE_STORAGE, modality),
        "" => (uids::SECONDARY_CAPTURE_IMAGE_STORAGE, "OT".into()),
        _ => (uids::SECONDARY_CAPTURE_IMAGE_STORAGE, modality),
    }
}

fn check_size(cols: u32, rows: u32, len: usize, per_pixel: usize) -> Result<(), CaptureError> {
    if cols == 0 || rows == 0 || cols > MAX_CAPTURE_SIDE || rows > MAX_CAPTURE_SIDE {
        return Err(CaptureError::BadSize);
    }
    let pixels = cols as usize * rows as usize;
    if len != pixels * per_pixel {
        return Err(CaptureError::BadLength(len, pixels));
    }
    Ok(())
}

/// The header of an image of `source`'s study (SOP Common, Patient, General Study and Series,
/// General Equipment, instance number, content date and time) and its new UIDs.
fn header(
    source: &InstanceMeta,
    class: &str,
    modality: &str,
    options: &CaptureOptions,
) -> (Vec<Element>, String, String) {
    let series_uid = if options.series_uid.is_empty() {
        generate_uid()
    } else {
        options.series_uid.clone()
    };
    let sop_uid = generate_uid();
    let (date, time) = content_date_time(source, &options.content_date, &options.content_time);
    let mut elements = document_header(
        source,
        &DocumentHeader {
            sop_class_uid: class,
            modality,
            series_uid: &series_uid,
            sop_uid: &sop_uid,
            series_number: options.series_number,
            series_description: &options.series_description,
            instance_number: options.instance_number,
            content_date: &date,
            content_time: &time,
            institution: options.institution.as_deref(),
        },
    );
    // An image's General Series: no empty Referenced Performed Procedure Step Sequence
    // (type 3, one item when present); Laterality (2C) as its source's.
    elements.retain(|e| e.header().tag != tags::REFERENCED_PERFORMED_PROCEDURE_STEP_SEQUENCE);
    let src = |tag| source.raw.str(tag).unwrap_or_default();
    elements.push(text(tags::LATERALITY, VR::CS, &src(tags::LATERALITY)));
    if class == uids::SECONDARY_CAPTURE_IMAGE_STORAGE {
        // Its IOD has no Image Plane: Patient Orientation (2C), unknown.
        elements.push(text(tags::PATIENT_ORIENTATION, VR::CS, ""));
    } else {
        // CT and MR: Patient Position (2C) as the source's.
        elements.push(text(
            tags::PATIENT_POSITION,
            VR::CS,
            &src(tags::PATIENT_POSITION),
        ));
    }
    (elements, series_uid, sop_uid)
}

/// Image Type, derivation and Secondary Capture equipment of an image.
fn derivation(class: &str, image_type: &[&str], options: &CaptureOptions) -> Vec<Element> {
    let mut elements = vec![
        DataElement::new(
            tags::IMAGE_TYPE,
            VR::CS,
            PrimitiveValue::Strs(image_type.iter().map(|s| s.to_string()).collect()),
        ),
        text(
            tags::DERIVATION_DESCRIPTION,
            VR::ST,
            &crate::seg::encode::single_value(&options.derivation, 1024),
        ),
    ];
    if class == uids::SECONDARY_CAPTURE_IMAGE_STORAGE {
        elements.push(text(tags::CONVERSION_TYPE, VR::CS, "WSD"));
    }
    elements
}

/// Encodes `image`, a plane shown of a series of `source`'s study and frame of reference, as a
/// derived image of that study (see the module's documentation for its class).
pub fn encode_reformatted(
    source: &InstanceMeta,
    image: &Reformatted,
    options: &CaptureOptions,
) -> Result<EncodedCapture, CaptureError> {
    crate::uid::check_uid_root().map_err(|e| CaptureError::UidRoot(e.to_string()))?;
    check_size(image.cols, image.rows, image.values.len(), 1)?;
    let rescale = Rescale::of(image.values)?;
    let (class, modality) = reformatted_class(source, rescale);
    let (mut elements, series_uid, sop_uid) = header(source, class, &modality, options);
    let mut image_type = vec!["DERIVED", "SECONDARY", "REFORMATTED"];
    if let Some(p) = image.projection {
        image_type.push(p.image_type());
    }
    elements.extend(derivation(class, &image_type, options));
    let plane = &image.plane;
    let src = |tag| source.raw.str(tag).unwrap_or_default();
    elements.extend([
        // Frame of Reference.
        text(
            tags::FRAME_OF_REFERENCE_UID,
            VR::UI,
            source.frame_of_reference_uid.as_deref().unwrap_or_default(),
        ),
        lo(
            tags::POSITION_REFERENCE_INDICATOR,
            &src(tags::POSITION_REFERENCE_INDICATOR),
        ),
        // Image Plane.
        decimals(
            tags::IMAGE_POSITION_PATIENT,
            &[plane.position.x, plane.position.y, plane.position.z],
        ),
        decimals(
            tags::IMAGE_ORIENTATION_PATIENT,
            &[
                plane.row_cosines.x,
                plane.row_cosines.y,
                plane.row_cosines.z,
                plane.col_cosines.x,
                plane.col_cosines.y,
                plane.col_cosines.z,
            ],
        ),
        decimals(tags::PIXEL_SPACING, &[plane.row_spacing, plane.col_spacing]),
        // Image Pixel.
        shorts(tags::SAMPLES_PER_PIXEL, &[1]),
        text(tags::PHOTOMETRIC_INTERPRETATION, VR::CS, "MONOCHROME2"),
        shorts(tags::ROWS, &[image.rows as u16]),
        shorts(tags::COLUMNS, &[image.cols as u16]),
        shorts(tags::BITS_ALLOCATED, &[16]),
        shorts(tags::BITS_STORED, &[16]),
        shorts(tags::HIGH_BIT, &[15]),
        shorts(tags::PIXEL_REPRESENTATION, &[u16::from(rescale.signed)]),
        DataElement::new(
            tags::PIXEL_DATA,
            VR::OW,
            PrimitiveValue::from(rescale.samples(image.values)),
        ),
    ]);
    if let Some(t) = image.thickness.filter(|t| t.is_finite() && *t > 0.0) {
        elements.push(decimals(tags::SLICE_THICKNESS, &[t]));
    }
    if let Some((centre, width)) = image.window.filter(|(c, w)| c.is_finite() && *w > 0.0) {
        elements.push(decimals(tags::WINDOW_CENTER, &[centre]));
        elements.push(decimals(tags::WINDOW_WIDTH, &[width]));
    }
    match class {
        uids::MR_IMAGE_STORAGE => elements.extend(mr_acquisition(source)),
        _ => {
            // CT Image (KVP and Acquisition Number of type 2), or the Modality LUT of a
            // Secondary Capture.
            if class == uids::CT_IMAGE_STORAGE {
                elements.push(text(tags::KVP, VR::DS, &src(tags::KVP)));
                elements.push(text(tags::ACQUISITION_NUMBER, VR::IS, ""));
            }
            elements.push(decimals(tags::RESCALE_INTERCEPT, &[rescale.intercept]));
            elements.push(decimals(tags::RESCALE_SLOPE, &[rescale.slope]));
            let rescale_type = if class == uids::CT_IMAGE_STORAGE {
                "HU"
            } else {
                "US"
            };
            elements.push(text(tags::RESCALE_TYPE, VR::LO, rescale_type));
        }
    }
    write(elements, series_uid, sop_uid, class, modality)
}

/// The attributes of the MR Image module an MR plane copies from its source: Scanning Sequence
/// and Sequence Variant (type 1, « RM » and « NONE » when missing), then those of type 2.
fn mr_acquisition(source: &InstanceMeta) -> Vec<Element> {
    let src = |tag| source.raw.str(tag).unwrap_or_default();
    // Every value of a multi-valued attribute.
    let all = |tag| source.raw.strings(tag).join("\\");
    let or = |tag, default: &str| {
        let v = all(tag);
        if v.trim().is_empty() {
            default.to_owned()
        } else {
            v
        }
    };
    let multi = |tag, value: String| {
        DataElement::new(
            tag,
            VR::CS,
            PrimitiveValue::Strs(value.split('\\').map(str::to_owned).collect()),
        )
    };
    vec![
        multi(tags::SCANNING_SEQUENCE, or(tags::SCANNING_SEQUENCE, "RM")),
        multi(tags::SEQUENCE_VARIANT, or(tags::SEQUENCE_VARIANT, "NONE")),
        multi(tags::SCAN_OPTIONS, all(tags::SCAN_OPTIONS)),
        text(
            tags::MR_ACQUISITION_TYPE,
            VR::CS,
            &src(tags::MR_ACQUISITION_TYPE),
        ),
        text(tags::REPETITION_TIME, VR::DS, &src(tags::REPETITION_TIME)),
        text(tags::ECHO_TIME, VR::DS, &src(tags::ECHO_TIME)),
        text(
            tags::ECHO_TRAIN_LENGTH,
            VR::IS,
            &src(tags::ECHO_TRAIN_LENGTH),
        ),
    ]
}

/// Encodes `rgb` (`cols × rows` pixels, three bytes each, row by row), the pixels of a view of
/// a series of `source`'s study (a 3D rendering, a whole slide), as a Secondary Capture of that
/// study, without geometry.
pub fn encode_screen(
    source: &InstanceMeta,
    rgb: &[u8],
    cols: u32,
    rows: u32,
    options: &CaptureOptions,
) -> Result<EncodedCapture, CaptureError> {
    crate::uid::check_uid_root().map_err(|e| CaptureError::UidRoot(e.to_string()))?;
    check_size(cols, rows, rgb.len(), 3)?;
    let class = uids::SECONDARY_CAPTURE_IMAGE_STORAGE;
    let modality = source
        .raw
        .str(tags::MODALITY)
        .map(|m| m.trim().to_ascii_uppercase())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "OT".into());
    let (mut elements, series_uid, sop_uid) = header(source, class, &modality, options);
    elements.extend(derivation(class, &["DERIVED", "SECONDARY"], options));
    let mut data = rgb.to_vec();
    if data.len() % 2 == 1 {
        data.push(0);
    }
    elements.extend([
        text(tags::BURNED_IN_ANNOTATION, VR::CS, "NO"),
        shorts(tags::SAMPLES_PER_PIXEL, &[3]),
        text(tags::PHOTOMETRIC_INTERPRETATION, VR::CS, "RGB"),
        shorts(tags::PLANAR_CONFIGURATION, &[0]),
        shorts(tags::ROWS, &[rows as u16]),
        shorts(tags::COLUMNS, &[cols as u16]),
        shorts(tags::BITS_ALLOCATED, &[8]),
        shorts(tags::BITS_STORED, &[8]),
        shorts(tags::HIGH_BIT, &[7]),
        shorts(tags::PIXEL_REPRESENTATION, &[0]),
        DataElement::new(tags::PIXEL_DATA, VR::OB, PrimitiveValue::from(data)),
    ]);
    write(elements, series_uid, sop_uid, class, modality)
}

fn write(
    mut elements: Vec<Element>,
    series_uid: String,
    sop_uid: String,
    class: &str,
    modality: String,
) -> Result<EncodedCapture, CaptureError> {
    // Type 2 attributes are written even empty; empty ones of type 3 are left out.
    elements.retain(|e| !e.is_empty() || is_type2(e.header().tag));
    let part10 = write_part10(elements).map_err(|e| CaptureError::Dicom(e.to_string()))?;
    Ok(EncodedCapture {
        part10,
        series_uid,
        sop_uid,
        sop_class_uid: class.to_owned(),
        modality,
    })
}

/// Attributes of type 2 an image writes even empty.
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
        tags::SERIES_NUMBER,
        tags::INSTANCE_NUMBER,
        tags::POSITION_REFERENCE_INDICATOR,
        tags::LATERALITY,
        tags::PATIENT_ORIENTATION,
        tags::PATIENT_POSITION,
        tags::KVP,
        tags::ACQUISITION_NUMBER,
        tags::SCAN_OPTIONS,
        tags::MR_ACQUISITION_TYPE,
        tags::ECHO_TIME,
        tags::ECHO_TRAIN_LENGTH,
    ]
    .contains(&tag)
}

#[cfg(test)]
mod tests;
