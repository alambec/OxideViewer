//! Study, series and instance metadata built from DICOM JSON.

use std::sync::Arc;

use dicom_dictionary_std::tags;

use crate::geometry::{ImagePlane, Vec3};
use crate::image::palette::{ColorPalette, PaletteSource, palette_source};
use crate::image::{ModalityLut, VoiFunction, VoiWindow};
use crate::json::DicomJson;

/// SOP Class UID of RT Dose Storage.
pub const RTDOSE_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.481.2";

/// Modality LUT of an instance: Rescale Slope/Intercept, except for RT
/// Dose, whose stored values times Dose Grid Scaling are doses (the RT Dose
/// module has no rescale).
fn modality_lut(ds: &DicomJson) -> ModalityLut {
    if ds.str(tags::SOP_CLASS_UID).as_deref() == Some(RTDOSE_SOP_CLASS) {
        return ModalityLut {
            slope: ds
                .f64(tags::DOSE_GRID_SCALING)
                .filter(|s| s.is_finite() && *s > 0.0)
                .unwrap_or(1.0),
            intercept: 0.0,
        };
    }
    ModalityLut {
        slope: ds.f64(tags::RESCALE_SLOPE).unwrap_or(1.0),
        intercept: ds.f64(tags::RESCALE_INTERCEPT).unwrap_or(0.0),
    }
}

/// Pixels of one frame at most (64 Mpx). A frame above it cannot be shown
/// within the texture budget anyway, and every buffer sized from the
/// metadata (frames, overlays, labelmaps) stays bounded by it.
pub const MAX_FRAME_PIXELS: usize = 1 << 26;
/// Frames of one instance at most; real whole-slide instances stay far
/// below.
pub const MAX_FRAMES: u32 = 1 << 20;

/// Metadata that cannot be used: a required attribute is missing, or the
/// Image Pixel module describes an image too large to be handled.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MetaError {
    #[error("missing {0}")]
    MissingUid(&'static str),
    /// Rows × Columns above [`MAX_FRAME_PIXELS`] or Number of Frames above
    /// [`MAX_FRAMES`]: refused, so that the series fails to load with a
    /// visible reason instead of being sized from hostile metadata.
    #[error("image {rows}×{columns} de {frames} frames trop grande")]
    TooLarge {
        rows: u16,
        columns: u16,
        frames: u32,
    },
}

/// Photometric Interpretation (0028,0004).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Photometric {
    Monochrome1,
    Monochrome2,
    Rgb,
    PaletteColor,
    YbrFull,
    YbrFull422,
    YbrPartial422,
    /// JPEG 2000 with the irreversible / reversible colour transform.
    YbrIct,
    YbrRct,
    Other(String),
}

impl Photometric {
    pub fn parse(value: &str) -> Photometric {
        match value.trim() {
            "MONOCHROME1" => Photometric::Monochrome1,
            "MONOCHROME2" => Photometric::Monochrome2,
            "RGB" => Photometric::Rgb,
            "PALETTE COLOR" => Photometric::PaletteColor,
            "YBR_FULL" => Photometric::YbrFull,
            "YBR_FULL_422" => Photometric::YbrFull422,
            "YBR_PARTIAL_422" => Photometric::YbrPartial422,
            "YBR_ICT" => Photometric::YbrIct,
            "YBR_RCT" => Photometric::YbrRct,
            other => Photometric::Other(other.to_owned()),
        }
    }

    /// The attribute value, inverse of `parse`.
    pub fn as_dicom(&self) -> &str {
        match self {
            Photometric::Monochrome1 => "MONOCHROME1",
            Photometric::Monochrome2 => "MONOCHROME2",
            Photometric::Rgb => "RGB",
            Photometric::PaletteColor => "PALETTE COLOR",
            Photometric::YbrFull => "YBR_FULL",
            Photometric::YbrFull422 => "YBR_FULL_422",
            Photometric::YbrPartial422 => "YBR_PARTIAL_422",
            Photometric::YbrIct => "YBR_ICT",
            Photometric::YbrRct => "YBR_RCT",
            Photometric::Other(value) => value,
        }
    }

    /// One of the YCbCr interpretations.
    pub fn is_ybr(&self) -> bool {
        matches!(
            self,
            Photometric::YbrFull
                | Photometric::YbrFull422
                | Photometric::YbrPartial422
                | Photometric::YbrIct
                | Photometric::YbrRct
        )
    }

    /// Native samples are 4:2:2: `Y1 Y2 Cb Cr` per pair of pixels of a row.
    pub fn is_422(&self) -> bool {
        matches!(self, Photometric::YbrFull422 | Photometric::YbrPartial422)
    }
}

/// Image Pixel module attributes needed to decode native pixel data.
#[derive(Debug, Clone, PartialEq)]
pub struct PixelModule {
    pub rows: u16,
    pub columns: u16,
    pub samples_per_pixel: u16,
    pub photometric: Photometric,
    pub bits_allocated: u16,
    pub bits_stored: u16,
    pub high_bit: u16,
    /// Pixel Representation = 1 (two's complement).
    pub signed: bool,
    pub planar_configuration: u16,
    pub number_of_frames: u32,
}

impl PixelModule {
    /// A colour image: three samples per pixel, or indices into a palette.
    /// Never to be taken for grey values (MPR, 3D, densities, ROI).
    pub fn is_color(&self) -> bool {
        self.samples_per_pixel == 3 || self.photometric == Photometric::PaletteColor
    }
}

/// One row of a QIDO-RS study search.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StudySummary {
    pub study_uid: String,
    pub patient_name: String,
    pub patient_id: String,
    /// Issuer of Patient ID (0010,0021), empty when the server does not
    /// return it (the IDC proxy never does, even asked by `includefield`).
    pub issuer_of_patient_id: String,
    pub patient_birth_date: String,
    pub patient_sex: String,
    pub study_date: String,
    pub study_time: String,
    pub accession_number: String,
    pub description: String,
    pub modalities: Vec<String>,
    pub num_series: Option<u32>,
    pub num_instances: Option<u32>,
}

/// One row of a QIDO-RS series search.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SeriesSummary {
    pub study_uid: String,
    pub series_uid: String,
    pub modality: String,
    pub description: String,
    pub series_number: Option<i32>,
    pub num_instances: Option<u32>,
    /// SOP Class UIDs of its instances, when they were looked up (QIDO-RS
    /// at instance level: a series level search does not give them); the
    /// viewer does it for the series of waveform modalities, whose
    /// instances may be images or documents too.
    pub sop_classes: Option<Vec<String>>,
}

/// Per-instance metadata from WADO-RS `/metadata`.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceMeta {
    pub study_uid: String,
    pub series_uid: String,
    pub sop_instance_uid: String,
    pub sop_class_uid: String,
    pub instance_number: Option<i32>,
    pub frame_of_reference_uid: Option<String>,
    pub pixel: Option<PixelModule>,
    pub plane: Option<ImagePlane>,
    pub modality_lut: ModalityLut,
    pub voi: Vec<VoiWindow>,
    /// The Palette Color LUT of a `PALETTE COLOR` image (`PaletteSource::None`
    /// otherwise: a monochrome image carrying a table ignores it).
    pub palette: PaletteSource,
    /// The full dataset, for the tag browser and modality-specific modules.
    pub raw: DicomJson,
}

fn required(ds: &DicomJson, tag: dicom_core::Tag, name: &'static str) -> Result<String, MetaError> {
    ds.str(tag)
        .filter(|s| !s.is_empty())
        .ok_or(MetaError::MissingUid(name))
}

fn text(ds: &DicomJson, tag: dicom_core::Tag) -> String {
    ds.str(tag).unwrap_or_default()
}

impl StudySummary {
    pub fn from_json(ds: &DicomJson) -> Result<StudySummary, MetaError> {
        Ok(StudySummary {
            study_uid: required(ds, tags::STUDY_INSTANCE_UID, "StudyInstanceUID")?,
            patient_name: text(ds, tags::PATIENT_NAME),
            patient_id: text(ds, tags::PATIENT_ID),
            issuer_of_patient_id: text(ds, tags::ISSUER_OF_PATIENT_ID),
            patient_birth_date: text(ds, tags::PATIENT_BIRTH_DATE),
            patient_sex: text(ds, tags::PATIENT_SEX),
            study_date: text(ds, tags::STUDY_DATE),
            study_time: text(ds, tags::STUDY_TIME),
            accession_number: text(ds, tags::ACCESSION_NUMBER),
            description: text(ds, tags::STUDY_DESCRIPTION),
            modalities: ds.strings(tags::MODALITIES_IN_STUDY),
            num_series: ds.u32(tags::NUMBER_OF_STUDY_RELATED_SERIES),
            num_instances: ds.u32(tags::NUMBER_OF_STUDY_RELATED_INSTANCES),
        })
    }
}

impl SeriesSummary {
    pub fn from_json(ds: &DicomJson) -> Result<SeriesSummary, MetaError> {
        let study_uid = required(ds, tags::STUDY_INSTANCE_UID, "StudyInstanceUID")?;
        SeriesSummary::with_study(ds, study_uid)
    }

    /// A result of the series search of study `study_uid`, which need not
    /// repeat the StudyInstanceUID (PS3.18 only requires the attributes of
    /// the series level there).
    pub fn from_json_in_study(ds: &DicomJson, study_uid: &str) -> Result<SeriesSummary, MetaError> {
        let study_uid = ds
            .str(tags::STUDY_INSTANCE_UID)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| study_uid.to_owned());
        SeriesSummary::with_study(ds, study_uid)
    }

    fn with_study(ds: &DicomJson, study_uid: String) -> Result<SeriesSummary, MetaError> {
        Ok(SeriesSummary {
            study_uid,
            series_uid: required(ds, tags::SERIES_INSTANCE_UID, "SeriesInstanceUID")?,
            modality: text(ds, tags::MODALITY),
            description: text(ds, tags::SERIES_DESCRIPTION),
            series_number: ds.i32(tags::SERIES_NUMBER),
            num_instances: ds.u32(tags::NUMBER_OF_SERIES_RELATED_INSTANCES),
            sop_classes: None,
        })
    }
}

fn u16_of(ds: &DicomJson, tag: dicom_core::Tag) -> Option<u16> {
    ds.u32(tag).and_then(|v| u16::try_from(v).ok())
}

/// The Image Pixel module of `ds`: `None` without one, an error when it
/// declares a frame above `MAX_FRAME_PIXELS` or more than `MAX_FRAMES`
/// frames (Rows × Columns is checked, as it overflows 32 bits).
fn pixel_module(ds: &DicomJson) -> Result<Option<PixelModule>, MetaError> {
    let (Some(bits_allocated), Some(rows), Some(columns)) = (
        u16_of(ds, tags::BITS_ALLOCATED),
        u16_of(ds, tags::ROWS),
        u16_of(ds, tags::COLUMNS),
    ) else {
        return Ok(None);
    };
    let number_of_frames = ds.u32(tags::NUMBER_OF_FRAMES).unwrap_or(1).max(1);
    let pixels = usize::from(rows).checked_mul(usize::from(columns));
    if pixels.is_none_or(|p| p > MAX_FRAME_PIXELS) || number_of_frames > MAX_FRAMES {
        return Err(MetaError::TooLarge {
            rows,
            columns,
            frames: number_of_frames,
        });
    }
    let bits_stored = u16_of(ds, tags::BITS_STORED).unwrap_or(bits_allocated);
    Ok(Some(PixelModule {
        rows,
        columns,
        samples_per_pixel: u16_of(ds, tags::SAMPLES_PER_PIXEL).unwrap_or(1),
        photometric: Photometric::parse(
            &ds.str(tags::PHOTOMETRIC_INTERPRETATION)
                .unwrap_or_else(|| "MONOCHROME2".into()),
        ),
        bits_allocated,
        bits_stored,
        high_bit: u16_of(ds, tags::HIGH_BIT).unwrap_or(bits_stored.saturating_sub(1)),
        signed: ds.u32(tags::PIXEL_REPRESENTATION) == Some(1),
        planar_configuration: u16_of(ds, tags::PLANAR_CONFIGURATION).unwrap_or(0),
        number_of_frames,
    }))
}

fn image_plane(ds: &DicomJson) -> Option<ImagePlane> {
    let orientation = ds.f64s(tags::IMAGE_ORIENTATION_PATIENT);
    if orientation.len() < 6 {
        return None;
    }
    let spacing = ds.f64s(tags::PIXEL_SPACING);
    let plane = ImagePlane {
        position: Vec3::from_slice(&ds.f64s(tags::IMAGE_POSITION_PATIENT))?,
        row_cosines: Vec3::from_slice(&orientation[0..3])?,
        col_cosines: Vec3::from_slice(&orientation[3..6])?,
        row_spacing: *spacing.first()?,
        col_spacing: *spacing.get(1).or(spacing.first())?,
        slice_thickness: ds.f64(tags::SLICE_THICKNESS),
    };
    plane_is_sane(&plane).then_some(plane)
}

/// Whether a plane's geometry is usable. A plane with a non-finite position,
/// a zero or non-finite pixel spacing, or a degenerate orientation (cosines
/// not finite, not near-unit, or not near-orthogonal) — from a malformed or
/// hostile instance — is dropped, so the series shows no measurement in
/// millimetres rather than a silently wrong one (NaN and division by zero
/// would otherwise flow into the camera and the measurements). The tolerances
/// are loose enough to accept the usual rounding of real images.
fn plane_is_sane(p: &ImagePlane) -> bool {
    let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
    // 0.9..1.1 in length (squared norm).
    let near_unit = |v: Vec3| (0.81..=1.21).contains(&v.dot(v));
    finite(p.position)
        && finite(p.row_cosines)
        && finite(p.col_cosines)
        && p.row_spacing.is_finite()
        && p.col_spacing.is_finite()
        && p.row_spacing > 0.0
        && p.col_spacing > 0.0
        && near_unit(p.row_cosines)
        && near_unit(p.col_cosines)
        && p.row_cosines.dot(p.col_cosines).abs() < 0.1
}

fn voi_windows(ds: &DicomJson) -> Vec<VoiWindow> {
    let function = ds
        .str(tags::VOILUT_FUNCTION)
        .map(|f| VoiFunction::parse(&f))
        .unwrap_or_default();
    ds.f64s(tags::WINDOW_CENTER)
        .into_iter()
        .zip(ds.f64s(tags::WINDOW_WIDTH))
        .map(|(center, width)| VoiWindow {
            center,
            width,
            function,
        })
        .collect()
}

impl InstanceMeta {
    pub fn from_json(ds: &DicomJson) -> Result<InstanceMeta, MetaError> {
        let pixel = pixel_module(ds)?;
        let palette = match &pixel {
            Some(p) if p.photometric == Photometric::PaletteColor => palette_source(ds, p.signed),
            _ => PaletteSource::None,
        };
        Ok(InstanceMeta {
            study_uid: required(ds, tags::STUDY_INSTANCE_UID, "StudyInstanceUID")?,
            series_uid: required(ds, tags::SERIES_INSTANCE_UID, "SeriesInstanceUID")?,
            sop_instance_uid: required(ds, tags::SOP_INSTANCE_UID, "SOPInstanceUID")?,
            sop_class_uid: text(ds, tags::SOP_CLASS_UID),
            instance_number: ds.i32(tags::INSTANCE_NUMBER),
            frame_of_reference_uid: ds.str(tags::FRAME_OF_REFERENCE_UID),
            pixel,
            plane: image_plane(ds),
            modality_lut: modality_lut(ds),
            voi: voi_windows(ds),
            palette,
            raw: ds.clone(),
        })
    }

    /// Issuer of Patient ID (0010,0021) of its metadata, empty without one:
    /// read from `raw`, so every instance built from metadata (MPR planes
    /// included) carries it with its PatientID.
    pub fn issuer_of_patient_id(&self) -> String {
        text(&self.raw, tags::ISSUER_OF_PATIENT_ID)
    }

    /// The transfer syntax the instance is stored in, when its metadata
    /// say: among the values of Available Transfer Syntax UID (0008,3002),
    /// a compressed one (a server may offer the native syntax beside the
    /// stored one); else the file meta Transfer Syntax UID (0002,0010) some
    /// servers list (IDC); else a native one of (0008,3002); never `*`.
    pub fn stored_syntax(&self) -> Option<String> {
        let uids = |tag| -> Vec<String> {
            self.raw
                .strings(tag)
                .iter()
                .flat_map(|value| value.split('\\'))
                .map(|uid| uid.trim().trim_end_matches('\0').to_owned())
                .filter(|uid| !uid.is_empty() && uid != "*")
                .collect()
        };
        let available = uids(tags::AVAILABLE_TRANSFER_SYNTAX_UID);
        let compressed = available
            .iter()
            .find(|uid| !crate::image::color::is_native_syntax(uid));
        compressed
            .cloned()
            .or_else(|| uids(tags::TRANSFER_SYNTAX_UID).into_iter().next())
            .or_else(|| available.into_iter().next())
    }
}

/// Makes the instances whose inline palettes are equal share one table
/// (one copy per series instead of one per instance, and one `Arc` the
/// decoder can send once).
pub fn share_palettes(instances: &mut [InstanceMeta]) {
    let mut seen: Vec<Arc<ColorPalette>> = Vec::new();
    for meta in instances {
        let PaletteSource::Inline(palette) = &meta.palette else {
            continue;
        };
        match seen.iter().find(|p| **p == *palette) {
            Some(shared) => meta.palette = PaletteSource::Inline(Arc::clone(shared)),
            None => seen.push(Arc::clone(palette)),
        }
    }
}

/// One instance as listed by a QIDO-RS instance search: identifier,
/// number and the returned attributes (no pixel or contour data).
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceSummary {
    pub sop_uid: String,
    pub instance_number: Option<i32>,
    pub raw: DicomJson,
}

impl InstanceSummary {
    pub fn from_json(ds: &DicomJson) -> Result<InstanceSummary, MetaError> {
        Ok(InstanceSummary {
            sop_uid: required(ds, tags::SOP_INSTANCE_UID, "SOPInstanceUID")?,
            instance_number: ds.i32(tags::INSTANCE_NUMBER),
            raw: ds.clone(),
        })
    }
}

/// Whether an instance is a localizer: `LOCALIZER` among the values of its
/// Image Type (0008,0008), as the scout of an acquisition or the reference
/// image a scanner stores first in a reformatted series
/// (`DERIVED\PRIMARY\LOCALIZER\CT_SOM5 MPR` before
/// `DERIVED\PRIMARY\AXIAL\CT_SOM5 MPR` slices).
pub fn is_localizer(meta: &InstanceMeta) -> bool {
    meta.raw
        .strings(tags::IMAGE_TYPE)
        .iter()
        .any(|t| t.trim().eq_ignore_ascii_case("LOCALIZER"))
}

/// Whether the localizers of a series stand apart from its stack: the
/// series holds images with pixels of both kinds, videos aside (they hold
/// no slice: a localizer beside a video stays the stack). A series of
/// localizers only (a scout series) stays one stack.
pub fn localizers_apart(instances: &[InstanceMeta]) -> bool {
    let mut images = instances
        .iter()
        .filter(|m| m.pixel.is_some() && !is_video(m));
    let (mut localizer, mut other) = (false, false);
    for meta in &mut images {
        if is_localizer(meta) {
            localizer = true;
        } else {
            other = true;
        }
        if localizer && other {
            return true;
        }
    }
    false
}

/// Whether an instance is a video, before its stream is received
/// ([`crate::video::video_candidate`]: its transfer syntax, else its SOP
/// class, `YBR_PARTIAL_420` or Lossy Image Compression Method).
pub fn is_video(meta: &InstanceMeta) -> bool {
    meta.pixel.is_some() && crate::video::is_video_candidate(meta)
}

/// Whether the videos of a series stand apart from its stack: the series
/// holds videos and other images with pixels (photographs of an
/// endoscopy beside its video). The video cell shows them
/// ([`crate::stack::ImageStack::videos`]).
pub fn videos_apart(instances: &[InstanceMeta]) -> bool {
    let mut images = instances.iter().filter(|m| m.pixel.is_some());
    let (mut video, mut other) = (false, false);
    for meta in &mut images {
        if is_video(meta) {
            video = true;
        } else {
            other = true;
        }
        if video && other {
            return true;
        }
    }
    false
}

/// Whether a series is a video series: every instance with pixels is a
/// video (at least one). Its stack has no frame: no frame is ever asked
/// of the server for it.
pub fn is_video_series(instances: &[InstanceMeta]) -> bool {
    let mut images = instances.iter().filter(|m| m.pixel.is_some()).peekable();
    images.peek().is_some() && images.all(is_video)
}

/// Distinct orientations compared when looking for the dominant one; the
/// instances of any further orientation (hostile metadata) count for none.
const MAX_ORIENTATIONS: usize = 16;

/// Normal of the orientation most instances share (the first of equal
/// counts), `None` when an instance has no plane.
fn dominant_normal<'a>(instances: impl IntoIterator<Item = &'a InstanceMeta>) -> Option<Vec3> {
    let mut groups: Vec<(Vec3, usize)> = Vec::new();
    for meta in instances {
        let n = meta.plane?.normal();
        if let Some(group) = groups.iter_mut().find(|(g, _)| g.dot(n) > 1.0 - 1e-4) {
            group.1 += 1;
        } else if groups.len() < MAX_ORIENTATIONS {
            groups.push((n, 1));
        }
    }
    // `max_by_key` keeps the last of equal counts: reversed, the first.
    groups
        .into_iter()
        .rev()
        .max_by_key(|(_, count)| *count)
        .map(|(n, _)| n)
}

/// Orders instances along the slice normal when every instance has a plane,
/// otherwise by Instance Number (missing numbers last). The normal is that
/// of the orientation most instances share, so an image of another
/// orientation stored first (a localizer) does not decide the order. When
/// the localizers stand apart ([`localizers_apart`]), they come first, by
/// Instance Number, and the other images are ordered among themselves.
/// Videos ([`is_video`]) come last, by Instance Number.
pub fn sort_instances(instances: &mut [InstanceMeta]) {
    // Videos last (by Instance Number): they hold no slice of the stack.
    let instances = if instances.iter().any(is_video) {
        instances.sort_by_key(is_video);
        let split = instances.partition_point(|m| !is_video(m));
        let (images, videos) = instances.split_at_mut(split);
        videos.sort_by_key(|m| m.instance_number.unwrap_or(i32::MAX));
        images
    } else {
        instances
    };
    let images = if localizers_apart(instances) {
        // Stable: the localizers first, each part in its received order.
        instances.sort_by_key(|m| !is_localizer(m));
        let split = instances.partition_point(is_localizer);
        let (localizers, images) = instances.split_at_mut(split);
        localizers.sort_by_key(|m| m.instance_number.unwrap_or(i32::MAX));
        images
    } else {
        instances
    };
    match dominant_normal(images.iter()) {
        Some(n) => {
            let key = |m: &InstanceMeta| m.plane.map_or(0.0, |p| p.position.dot(n));
            images.sort_by(|a, b| key(a).total_cmp(&key(b)));
        }
        None => images.sort_by_key(|m| m.instance_number.unwrap_or(i32::MAX)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Vec3;
    use crate::image::VoiFunction;
    use serde_json::json;

    fn ds(v: serde_json::Value) -> DicomJson {
        DicomJson::from_value(v).unwrap()
    }

    #[test]
    fn stored_syntax_comes_from_the_metadata() {
        let meta = |extra: serde_json::Value| {
            let mut v = json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": ["3"]}
            });
            for (k, val) in extra.as_object().unwrap() {
                v[k] = val.clone();
            }
            InstanceMeta::from_json(&ds(v)).unwrap()
        };
        // Orthanc lists neither.
        assert_eq!(meta(json!({})).stored_syntax(), None);
        // IDC: the file meta's.
        let idc = meta(json!({"00020010": {"vr": "UI", "Value": ["1.2.840.10008.1.2.4.80"]}}));
        assert_eq!(
            idc.stored_syntax().as_deref(),
            Some("1.2.840.10008.1.2.4.80")
        );
        // (0008,3002) first.
        let both = meta(json!({
            "00083002": {"vr": "UI", "Value": ["1.2.840.10008.1.2.4.201"]},
            "00020010": {"vr": "UI", "Value": ["1.2.840.10008.1.2.1"]}
        }));
        assert_eq!(
            both.stored_syntax().as_deref(),
            Some("1.2.840.10008.1.2.4.201")
        );
        // A wildcard says nothing.
        let any = meta(json!({
            "00083002": {"vr": "UI", "Value": ["*"]},
            "00020010": {"vr": "UI", "Value": ["1.2.840.10008.1.2.4.81"]}
        }));
        assert_eq!(
            any.stored_syntax().as_deref(),
            Some("1.2.840.10008.1.2.4.81")
        );
    }

    #[test]
    fn stored_syntax_of_several_available_syntaxes() {
        let meta = |extra: serde_json::Value| {
            let mut v = json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": ["3"]}
            });
            for (k, val) in extra.as_object().unwrap() {
                v[k] = val.clone();
            }
            InstanceMeta::from_json(&ds(v)).unwrap().stored_syntax()
        };
        // A server offering the native syntax beside the stored one: the
        // compressed one is how it is stored, whatever the order.
        assert_eq!(
            meta(json!({"00083002": {"vr": "UI", "Value": [
                "1.2.840.10008.1.2.1", "*", "1.2.840.10008.1.2.4.80"
            ]}}))
            .as_deref(),
            Some("1.2.840.10008.1.2.4.80")
        );
        // Values in one string, as some servers write them.
        assert_eq!(
            meta(json!({"00083002": {"vr": "UI", "Value": [
                "1.2.840.10008.1.2.1\\1.2.840.10008.1.2.4.201"
            ]}}))
            .as_deref(),
            Some("1.2.840.10008.1.2.4.201")
        );
        // Only native syntaxes available: the file meta's, when listed.
        let native = json!({"vr": "UI", "Value": ["1.2.840.10008.1.2.1"]});
        assert_eq!(
            meta(json!({
                "00083002": native,
                "00020010": {"vr": "UI", "Value": ["1.2.840.10008.1.2.4.81"]}
            }))
            .as_deref(),
            Some("1.2.840.10008.1.2.4.81")
        );
        // Else the native one.
        assert_eq!(
            meta(json!({"00083002": native})).as_deref(),
            Some("1.2.840.10008.1.2.1")
        );
        assert_eq!(
            meta(json!({"00083002": {"vr": "UI", "Value": ["*"]}})),
            None
        );
    }

    fn dose_instance(scaling: Option<f64>) -> InstanceMeta {
        let mut v = json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["3"]},
            "00080016": {"vr": "UI", "Value": [RTDOSE_SOP_CLASS]},
            "00281053": {"vr": "DS", "Value": [7.0]}
        });
        if let Some(s) = scaling {
            v["3004000E"] = json!({"vr": "DS", "Value": [s]});
        }
        InstanceMeta::from_json(&ds(v)).unwrap()
    }

    fn instance_with_geometry(spacing: serde_json::Value, iop: serde_json::Value) -> InstanceMeta {
        InstanceMeta::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["3"]},
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
            "00280010": {"vr": "US", "Value": [4]},
            "00280011": {"vr": "US", "Value": [4]},
            "00280100": {"vr": "US", "Value": [16]},
            "00200032": {"vr": "DS", "Value": [0.0, 0.0, 0.0]},
            "00200037": {"vr": "DS", "Value": iop},
            "00280030": {"vr": "DS", "Value": spacing}
        })))
        .unwrap()
    }

    #[test]
    fn sane_geometry_gives_a_plane() {
        let axial = json!([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert!(
            instance_with_geometry(json!([1.0, 1.0]), axial)
                .plane
                .is_some()
        );
    }

    #[test]
    fn unusable_geometry_drops_the_plane() {
        let axial = json!([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        // Zero and negative pixel spacing (division by zero in measurements).
        assert!(
            instance_with_geometry(json!([0.0, 0.0]), axial.clone())
                .plane
                .is_none()
        );
        assert!(
            instance_with_geometry(json!([-1.0, 1.0]), axial.clone())
                .plane
                .is_none()
        );
        // A degenerate (zero) orientation vector.
        let zero_row = json!([0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert!(
            instance_with_geometry(json!([1.0, 1.0]), zero_row)
                .plane
                .is_none()
        );
        // Non-orthogonal axes.
        let skew = json!([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        assert!(
            instance_with_geometry(json!([1.0, 1.0]), skew)
                .plane
                .is_none()
        );
    }

    #[test]
    fn dose_scaling_is_the_modality_lut() {
        let m = dose_instance(Some(1e-5));
        assert_eq!(m.modality_lut.slope, 1e-5);
        assert_eq!(m.modality_lut.intercept, 0.0);
        assert!((m.modality_lut.apply(6_600_000.0) - 66.0).abs() < 1e-9);
    }

    #[test]
    fn dose_without_scaling_keeps_raw_values() {
        let m = dose_instance(None);
        assert_eq!(m.modality_lut.slope, 1.0);
    }

    #[test]
    fn rescale_of_other_classes_is_unchanged() {
        let m = InstanceMeta::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["3"]},
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
            "3004000E": {"vr": "DS", "Value": [0.5]},
            "00281052": {"vr": "DS", "Value": [-1024]},
            "00281053": {"vr": "DS", "Value": [1]}
        })))
        .unwrap();
        assert_eq!(m.modality_lut.slope, 1.0);
        assert_eq!(m.modality_lut.intercept, -1024.0);
    }

    #[test]
    fn instance_summary_from_qido_json() {
        let i = InstanceSummary::from_json(&ds(json!({
            "00080018": {"vr": "UI", "Value": ["1.2.3.4"]},
            "00200013": {"vr": "IS", "Value": [2]},
            "30060008": {"vr": "DA", "Value": ["20261103"]},
        })))
        .unwrap();
        assert_eq!(i.sop_uid, "1.2.3.4");
        assert_eq!(i.instance_number, Some(2));
        assert_eq!(
            i.raw.str(tags::STRUCTURE_SET_DATE).as_deref(),
            Some("20261103")
        );
        assert!(InstanceSummary::from_json(&ds(json!({}))).is_err());
    }

    #[test]
    fn study_summary_from_qido_json() {
        let s = StudySummary::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^John"}]},
            "00100020": {"vr": "LO", "Value": ["PID1"]},
            "00080020": {"vr": "DA", "Value": ["20240115"]},
            "00080061": {"vr": "CS", "Value": ["CT", "SEG"]},
            "00201206": {"vr": "IS", "Value": [3]},
            "00081030": {"vr": "LO", "Value": ["Thorax"]}
        })))
        .unwrap();
        assert_eq!(s.study_uid, "1.2.3");
        assert_eq!(s.patient_name, "Doe^John");
        assert_eq!(s.patient_id, "PID1");
        assert_eq!(s.study_date, "20240115");
        assert_eq!(s.modalities, vec!["CT", "SEG"]);
        assert_eq!(s.num_series, Some(3));
        assert_eq!(s.num_instances, None);
        assert_eq!(s.description, "Thorax");
        assert_eq!(s.accession_number, "");
        assert_eq!(s.issuer_of_patient_id, "");
    }

    #[test]
    fn study_summary_and_instance_read_the_issuer() {
        let s = StudySummary::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
            "00100020": {"vr": "LO", "Value": ["PID1"]},
            "00100021": {"vr": "LO", "Value": ["HOSP-A"]}
        })))
        .unwrap();
        assert_eq!(s.issuer_of_patient_id, "HOSP-A");
        let i = InstanceMeta::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
            "00080018": {"vr": "UI", "Value": ["1.2.3.4.5"]},
            "00100021": {"vr": "LO", "Value": ["HOSP-A"]}
        })))
        .unwrap();
        assert_eq!(i.issuer_of_patient_id(), "HOSP-A");
        let without = InstanceMeta::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
            "00080018": {"vr": "UI", "Value": ["1.2.3.4.5"]}
        })))
        .unwrap();
        assert_eq!(without.issuer_of_patient_id(), "");
    }

    #[test]
    fn study_summary_requires_uid() {
        let err = StudySummary::from_json(&ds(json!({}))).unwrap_err();
        assert_eq!(err, MetaError::MissingUid("StudyInstanceUID"));
    }

    #[test]
    fn series_summary_from_qido_json() {
        let s = SeriesSummary::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
            "00080060": {"vr": "CS", "Value": ["CT"]},
            "00200011": {"vr": "IS", "Value": ["2"]},
            "00201209": {"vr": "IS", "Value": [64]}
        })))
        .unwrap();
        assert_eq!(s.series_uid, "1.2.3.4");
        assert_eq!(s.modality, "CT");
        assert_eq!(s.series_number, Some(2));
        assert_eq!(s.num_instances, Some(64));
    }

    #[test]
    fn series_summary_in_study_takes_the_study_uid_of_the_search() {
        // Study-scoped QIDO-RS results need not repeat the StudyInstanceUID.
        let without = ds(json!({"0020000E": {"vr": "UI", "Value": ["1.2.3.4"]}}));
        assert!(SeriesSummary::from_json(&without).is_err());
        let s = SeriesSummary::from_json_in_study(&without, "1.2.3").unwrap();
        assert_eq!(
            (s.study_uid.as_str(), s.series_uid.as_str()),
            ("1.2.3", "1.2.3.4")
        );

        let with = ds(json!({
            "0020000D": {"vr": "UI", "Value": ["9.9"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]}
        }));
        assert_eq!(
            SeriesSummary::from_json_in_study(&with, "1.2.3")
                .unwrap()
                .study_uid,
            "9.9"
        );
        assert!(SeriesSummary::from_json_in_study(&ds(json!({})), "1.2.3").is_err());
    }

    fn ct_instance(sop: &str, z: f64, number: i32) -> serde_json::Value {
        json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
            "00080018": {"vr": "UI", "Value": [sop]},
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
            "00200013": {"vr": "IS", "Value": [number]},
            "00200052": {"vr": "UI", "Value": ["1.9"]},
            "00280010": {"vr": "US", "Value": [512]},
            "00280011": {"vr": "US", "Value": [256]},
            "00280002": {"vr": "US", "Value": [1]},
            "00280004": {"vr": "CS", "Value": ["MONOCHROME2"]},
            "00280100": {"vr": "US", "Value": [16]},
            "00280101": {"vr": "US", "Value": [12]},
            "00280102": {"vr": "US", "Value": [11]},
            "00280103": {"vr": "US", "Value": [1]},
            "00200032": {"vr": "DS", "Value": [-100.0, -50.0, z]},
            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
            "00280030": {"vr": "DS", "Value": [0.5, 0.8]},
            "00180050": {"vr": "DS", "Value": [2.0]},
            "00281052": {"vr": "DS", "Value": [-1024]},
            "00281053": {"vr": "DS", "Value": [1]},
            "00281050": {"vr": "DS", "Value": [40, 400]},
            "00281051": {"vr": "DS", "Value": [400, 1500]}
        })
    }

    #[test]
    fn instance_meta_reads_pixel_module_plane_and_luts() {
        let m = InstanceMeta::from_json(&ds(ct_instance("1.5", 7.5, 1))).unwrap();
        assert_eq!(m.sop_instance_uid, "1.5");
        assert_eq!(m.frame_of_reference_uid.as_deref(), Some("1.9"));
        let p = m.pixel.unwrap();
        assert_eq!((p.rows, p.columns), (512, 256));
        assert_eq!(p.photometric, Photometric::Monochrome2);
        assert_eq!((p.bits_allocated, p.bits_stored, p.high_bit), (16, 12, 11));
        assert!(p.signed);
        assert_eq!(p.number_of_frames, 1);
        let plane = m.plane.unwrap();
        assert_eq!(plane.position, Vec3::new(-100.0, -50.0, 7.5));
        assert_eq!((plane.row_spacing, plane.col_spacing), (0.5, 0.8));
        assert_eq!(plane.slice_thickness, Some(2.0));
        assert_eq!(
            m.modality_lut,
            ModalityLut {
                slope: 1.0,
                intercept: -1024.0
            }
        );
        assert_eq!(m.voi.len(), 2);
        assert_eq!((m.voi[1].center, m.voi[1].width), (400.0, 1500.0));
        assert_eq!(m.voi[0].function, VoiFunction::Linear);
    }

    #[test]
    fn instance_meta_without_pixel_module_is_ok() {
        let m = InstanceMeta::from_json(&ds(json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["3"]}
        })))
        .unwrap();
        assert!(m.pixel.is_none());
        assert!(m.plane.is_none());
        assert_eq!(m.modality_lut, ModalityLut::default());
        assert!(m.voi.is_empty());
    }

    #[test]
    fn instance_meta_refuses_oversized_pixel_modules() {
        let mut v = ct_instance("1", 0.0, 1);
        v["00280010"] = json!({"vr": "US", "Value": [65535]});
        v["00280011"] = json!({"vr": "US", "Value": [65535]});
        let err = InstanceMeta::from_json(&ds(v)).unwrap_err();
        assert_eq!(
            err,
            MetaError::TooLarge {
                rows: 65535,
                columns: 65535,
                frames: 1
            }
        );
        assert_eq!(err.to_string(), "image 65535×65535 de 1 frames trop grande");
        // 8192 × 8192 is the largest accepted frame, with up to 2^20 frames.
        let mut v = ct_instance("1", 0.0, 1);
        v["00280010"] = json!({"vr": "US", "Value": [8192]});
        v["00280011"] = json!({"vr": "US", "Value": [8192]});
        v["00280008"] = json!({"vr": "IS", "Value": [MAX_FRAMES]});
        let p = InstanceMeta::from_json(&ds(v)).unwrap().pixel.unwrap();
        assert_eq!(
            (p.rows, p.columns, p.number_of_frames),
            (8192, 8192, MAX_FRAMES)
        );
        let mut v = ct_instance("1", 0.0, 1);
        v["00280008"] = json!({"vr": "IS", "Value": [MAX_FRAMES + 1]});
        assert!(matches!(
            InstanceMeta::from_json(&ds(v)),
            Err(MetaError::TooLarge { frames, .. }) if frames == MAX_FRAMES + 1
        ));
    }

    #[test]
    fn voi_function_parsed_case_insensitively() {
        let mut v = ct_instance("1", 0.0, 1);
        v["00281056"] = json!({"vr": "CS", "Value": ["sigmoid"]});
        let m = InstanceMeta::from_json(&ds(v)).unwrap();
        assert!(m.voi.iter().all(|w| w.function == VoiFunction::Sigmoid));
    }

    #[test]
    fn instances_share_one_palette() {
        use base64::Engine;
        let palette_instance = |sop: &str, red: [u16; 2]| {
            let mut v = ct_instance(sop, 0.0, 1);
            v["00280004"] = json!({"vr": "CS", "Value": ["PALETTE COLOR"]});
            for (c, (d, t)) in [("1101", "1201"), ("1102", "1202"), ("1103", "1203")]
                .into_iter()
                .enumerate()
            {
                let words: Vec<u8> = (if c == 0 { red } else { [0, 255] })
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .collect();
                v[format!("0028{d}")] = json!({"vr": "US", "Value": [2, 0, 8]});
                v[format!("0028{t}")] = json!({
                    "vr": "OW",
                    "InlineBinary": base64::engine::general_purpose::STANDARD.encode(words)
                });
            }
            InstanceMeta::from_json(&ds(v)).unwrap()
        };
        let mut metas = vec![
            palette_instance("1", [10, 20]),
            palette_instance("2", [10, 20]),
            palette_instance("3", [30, 40]),
        ];
        share_palettes(&mut metas);
        let arc = |m: &InstanceMeta| match &m.palette {
            PaletteSource::Inline(p) => Arc::clone(p),
            other => panic!("inline palette expected, got {other:?}"),
        };
        assert!(Arc::ptr_eq(&arc(&metas[0]), &arc(&metas[1])));
        assert!(!Arc::ptr_eq(&arc(&metas[0]), &arc(&metas[2])));
        assert_eq!(arc(&metas[2]).entry(1), [40, 255, 255]);
        // A monochrome image carrying a table ignores it.
        let mut v = ct_instance("4", 0.0, 1);
        v["00281101"] = json!({"vr": "US", "Value": [2, 0, 8]});
        assert_eq!(
            InstanceMeta::from_json(&ds(v)).unwrap().palette,
            PaletteSource::None
        );
    }

    #[test]
    fn photometric_parse() {
        assert_eq!(Photometric::parse("MONOCHROME1"), Photometric::Monochrome1);
        assert_eq!(Photometric::parse("RGB"), Photometric::Rgb);
        for (text, p) in [
            ("YBR_FULL", Photometric::YbrFull),
            ("YBR_FULL_422", Photometric::YbrFull422),
            ("YBR_PARTIAL_422", Photometric::YbrPartial422),
            ("YBR_ICT", Photometric::YbrIct),
            ("YBR_RCT", Photometric::YbrRct),
            ("PALETTE COLOR", Photometric::PaletteColor),
        ] {
            assert_eq!(Photometric::parse(text), p);
            assert_eq!(p.as_dicom(), text);
        }
        assert!(Photometric::YbrRct.is_ybr() && !Photometric::Rgb.is_ybr());
        assert!(Photometric::YbrPartial422.is_422() && !Photometric::YbrFull.is_422());
        assert_eq!(
            Photometric::parse("YBR_PARTIAL_420"),
            Photometric::Other("YBR_PARTIAL_420".into())
        );
    }

    /// An instance of a series of endoscopy: a still photograph (JPEG) or
    /// a video (`.4.102`), or a video whose syntax the server does not say.
    fn endoscopy(sop: &str, number: i32, kind: &str) -> InstanceMeta {
        let mut v = json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": [sop]},
            "00200013": {"vr": "IS", "Value": [number]},
            "00280010": {"vr": "US", "Value": [144]},
            "00280011": {"vr": "US", "Value": [192]},
            "00280100": {"vr": "US", "Value": [8]},
            "00280002": {"vr": "US", "Value": [3]}
        });
        match kind {
            "still" => {
                v["00080016"] = json!({"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1"]});
                v["00280004"] = json!({"vr": "CS", "Value": ["YBR_FULL_422"]});
                v["00083002"] = json!({"vr": "UI", "Value": ["1.2.840.10008.1.2.4.50"]});
            }
            "video" => {
                v["00080016"] = json!({"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1.1"]});
                v["00280004"] = json!({"vr": "CS", "Value": ["YBR_PARTIAL_420"]});
                v["00083002"] = json!({"vr": "UI", "Value": ["1.2.840.10008.1.2.4.102"]});
            }
            _ => {
                // Orthanc: no syntax in the metadata.
                v["00080016"] = json!({"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1.1"]});
                v["00280004"] = json!({"vr": "CS", "Value": ["YBR_PARTIAL_420"]});
            }
        }
        InstanceMeta::from_json(&ds(v)).unwrap()
    }

    #[test]
    fn videos_apart_keeps_the_stills() {
        let mut series = vec![
            endoscopy("v", 1, "video"),
            endoscopy("b", 3, "still"),
            endoscopy("a", 2, "still"),
        ];
        assert!(videos_apart(&series));
        assert!(!is_video_series(&series));
        sort_instances(&mut series);
        let order: Vec<_> = series.iter().map(|m| m.sop_instance_uid.as_str()).collect();
        assert_eq!(order, ["a", "b", "v"]);
        let stack = crate::stack::ImageStack::from_series(series);
        let kept: Vec<_> = stack
            .instances
            .iter()
            .map(|m| m.sop_instance_uid.as_str())
            .collect();
        assert_eq!(kept, ["a", "b"]);
        assert_eq!(stack.len(), 2);
        assert_eq!(stack.videos.len(), 1);
        assert_eq!(stack.videos[0].sop_instance_uid, "v");
        // Stills only.
        assert!(!videos_apart(&[endoscopy("a", 1, "still")]));
    }

    #[test]
    fn a_localizer_beside_a_video_stays_in_the_stack() {
        let mut localizer = endoscopy("l", 1, "still");
        let mut v: serde_json::Value =
            serde_json::from_str(&localizer.raw.to_json_string()).unwrap();
        v["00080008"] = json!({"vr": "CS", "Value": ["ORIGINAL", "PRIMARY", "LOCALIZER"]});
        localizer = InstanceMeta::from_json(&ds(v)).unwrap();
        let series = vec![endoscopy("v", 2, "unsaid"), localizer.clone()];
        // The video is no other image: the localizer is the stack.
        assert!(!localizers_apart(&series));
        let mut sorted = series.clone();
        sort_instances(&mut sorted);
        assert_eq!(sops(&sorted), ["l", "v"]);
        let stack = crate::stack::ImageStack::from_series(series);
        assert_eq!(stack.len(), 1);
        assert!(stack.localizers.is_empty());
        assert_eq!(stack.videos.len(), 1);
        assert!(!is_video_series(&[
            endoscopy("v", 2, "unsaid"),
            localizer.clone()
        ]));
        // Beside other images too, it stands apart as before.
        let series = vec![
            endoscopy("v", 3, "unsaid"),
            localizer,
            endoscopy("a", 2, "still"),
        ];
        assert!(localizers_apart(&series));
        let stack = crate::stack::ImageStack::from_series(series);
        assert_eq!(stack.len(), 1);
        assert_eq!(stack.localizers.len(), 1);
        assert_eq!(stack.videos.len(), 1);
    }

    #[test]
    fn all_video_series_is_a_video_series() {
        let series = vec![endoscopy("v1", 1, "video"), endoscopy("v2", 2, "unsaid")];
        assert!(is_video(&series[1]));
        assert!(is_video_series(&series));
        assert!(!videos_apart(&series));
        // No frame of a video is in the stack: none is asked of the server.
        let stack = crate::stack::ImageStack::from_series(series);
        assert!(stack.is_empty());
        assert_eq!(stack.videos.len(), 2);
        assert!(!is_video_series(&[]));
        assert!(!is_video_series(&[endoscopy("a", 1, "still")]));
    }

    #[test]
    fn sort_instances_by_position_along_normal() {
        let mut v: Vec<InstanceMeta> = [("a", 10.0, 1), ("b", -5.0, 2), ("c", 2.5, 3)]
            .iter()
            .map(|(s, z, n)| InstanceMeta::from_json(&ds(ct_instance(s, *z, *n))).unwrap())
            .collect();
        sort_instances(&mut v);
        let order: Vec<_> = v.iter().map(|m| m.sop_instance_uid.as_str()).collect();
        assert_eq!(order, ["b", "c", "a"]);
    }

    /// An MPR slice (`AXIAL`) or the localizer stored before them: a coronal
    /// image whose position along y differs from the slices'.
    fn mpr_instance(sop: &str, z: f64, number: i32, localizer: bool) -> InstanceMeta {
        let mut v = ct_instance(sop, z, number);
        let kind = if localizer { "LOCALIZER" } else { "AXIAL" };
        v["00080008"] = json!({"vr": "CS", "Value": ["DERIVED", "PRIMARY", kind, "CT_SOM5 MPR"]});
        if localizer {
            v["00200032"] = json!({"vr": "DS", "Value": [-100.0, 30.0, 200.0]});
            v["00200037"] = json!({"vr": "DS", "Value": [1, 0, 0, 0, 0, -1]});
        }
        InstanceMeta::from_json(&ds(v)).unwrap()
    }

    fn sops(v: &[InstanceMeta]) -> Vec<&str> {
        v.iter().map(|m| m.sop_instance_uid.as_str()).collect()
    }

    #[test]
    fn localizer_is_read_from_the_image_type() {
        assert!(is_localizer(&mpr_instance("l", 0.0, 1, true)));
        assert!(!is_localizer(&mpr_instance("a", 0.0, 2, false)));
        let plain = InstanceMeta::from_json(&ds(ct_instance("p", 0.0, 1))).unwrap();
        assert!(!is_localizer(&plain));
    }

    #[test]
    fn localizers_stand_apart_only_beside_other_images() {
        let l = mpr_instance("l", 0.0, 1, true);
        let a = mpr_instance("a", 0.0, 2, false);
        assert!(localizers_apart(&[l.clone(), a.clone()]));
        assert!(!localizers_apart(&[a.clone(), a.clone()]));
        // A scout series stays whole.
        assert!(!localizers_apart(&[l.clone(), l.clone()]));
        // Instances without pixels do not count.
        let mut no_pixels = a.clone();
        no_pixels.pixel = None;
        assert!(!localizers_apart(&[l, no_pixels]));
    }

    #[test]
    fn a_localizer_stored_first_does_not_decide_the_order() {
        // Server order: the coronal localizer, then the slices out of order.
        // Along the localizer's normal (y) every slice is at the same place:
        // the slices used to keep the server's order.
        let mut v = vec![
            mpr_instance("l", 0.0, 1, true),
            mpr_instance("c", 8.0, 4, false),
            mpr_instance("a", 0.0, 2, false),
            mpr_instance("d", 12.0, 5, false),
            mpr_instance("b", 4.0, 3, false),
        ];
        sort_instances(&mut v);
        assert_eq!(sops(&v), ["l", "a", "b", "c", "d"]);
        // Wherever it comes, the localizer is put first.
        let mut v = vec![
            mpr_instance("b", 4.0, 3, false),
            mpr_instance("a", 0.0, 2, false),
            mpr_instance("l", 0.0, 1, true),
        ];
        sort_instances(&mut v);
        assert_eq!(sops(&v), ["l", "a", "b"]);
    }

    #[test]
    fn localizers_are_ordered_by_instance_number() {
        let mut v = vec![
            mpr_instance("a", 0.0, 3, false),
            mpr_instance("l2", 0.0, 2, true),
            mpr_instance("l1", 0.0, 1, true),
        ];
        sort_instances(&mut v);
        assert_eq!(sops(&v), ["l1", "l2", "a"]);
    }

    #[test]
    fn the_most_common_orientation_orders_the_series() {
        // A coronal image first, not flagged as a localizer: the axial slices
        // are still ordered along z.
        let mut coronal = mpr_instance("x", 0.0, 1, true);
        coronal.raw = ds(ct_instance("x", 0.0, 1));
        let mut v = vec![
            coronal,
            mpr_instance("b", 4.0, 3, false),
            mpr_instance("a", 0.0, 2, false),
            mpr_instance("c", 8.0, 4, false),
        ];
        sort_instances(&mut v);
        let axial: Vec<&str> = sops(&v).into_iter().filter(|s| *s != "x").collect();
        assert_eq!(axial, ["a", "b", "c"]);
    }

    #[test]
    fn sort_instances_falls_back_to_instance_number() {
        let mk = |sop: &str, n: i32| {
            InstanceMeta::from_json(&ds(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": [sop]},
                "00200013": {"vr": "IS", "Value": [n]}
            })))
            .unwrap()
        };
        let mut v = vec![mk("x", 3), mk("y", 1), mk("z", 2)];
        sort_instances(&mut v);
        let order: Vec<_> = v.iter().map(|m| m.sop_instance_uid.as_str()).collect();
        assert_eq!(order, ["y", "z", "x"]);
    }
}
