//! Measurements saved as, and loaded from, DICOM SR measurement reports.
//!
//! A measurement is recorded on the image it was drawn on, or in patient
//! space when it was drawn on an MPR plane (`SCOORD3D` in the base series'
//! frame of reference, its plane in `MPRPLANE`); read back, a measurement
//! in patient space is placed as decision 3 of BF-05 says
//! ([`place_in_patient_space`]).

use std::collections::HashSet;
use std::sync::Arc;

use oxideviewer_core::annotation::{
    Annotation, Measurement, MprPlaneRef, Unplaced, centroid, image_to_world, measure, on_plane,
    plane_normal, world_to_image,
};
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::pet::DisplayUnit;
use oxideviewer_core::rtdose::DoseUnits;
use oxideviewer_core::sr::tid1500::{
    AnnotationRecord, FunctionalQuantity, FunctionalStats as SrStats, GroupError, RecordPoints,
    RegionRef, ReportedAnnotation, tracking_uid_or_new,
};
use oxideviewer_core::sr::{Evidence, ImageRef};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::InstanceMeta;

use crate::data::DecodedFrame;
use crate::i18n::{tr, trf};
use crate::measure_values::{DoseReading, FunctionalStats, OverlayValue, PetReading};

/// Modality value unit of an instance (`HU` for CT).
pub fn value_unit(meta: &InstanceMeta) -> &'static str {
    if meta
        .raw
        .str(dicom_dictionary_std::tags::MODALITY)
        .as_deref()
        == Some("CT")
    {
        "HU"
    } else {
        ""
    }
}

/// What an instance says of the unit of its modality values, as
/// `AnnotationRecord::value_units` reads it: Units for a PET, Dose Units for
/// an RT Dose, Rescale Type otherwise.
pub fn value_units(meta: &InstanceMeta) -> Option<String> {
    use dicom_dictionary_std::tags;
    let tag = match meta.raw.str(tags::MODALITY).as_deref().map(str::trim) {
        Some("PT") => tags::UNITS,
        Some("RTDOSE") => tags::DOSE_UNITS,
        _ => tags::RESCALE_TYPE,
    };
    meta.raw
        .str(tag)
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty())
}

/// Index in `stack` of frame `frame` (1-based) of instance `sop_uid`.
pub fn slice_of(stack: &ImageStack, sop_uid: &str, frame: u32) -> Option<usize> {
    stack
        .frames
        .iter()
        .position(|f| f.frame == frame && stack.instances[f.instance].sop_instance_uid == sop_uid)
}

/// Instances a report refers to, each once, in the order first met
/// (deduplicated by SOP Instance UID: a set, not a scan of the list, for
/// the thousands of images of a reconstructed base).
#[derive(Debug, Clone, Default)]
pub struct EvidenceList {
    list: Vec<Evidence>,
    seen: HashSet<String>,
}

impl EvidenceList {
    pub fn push(&mut self, e: Evidence) {
        if self.seen.insert(e.sop_instance_uid.clone()) {
            self.list.push(e);
        }
    }

    pub fn into_vec(self) -> Vec<Evidence> {
        self.list
    }
}

impl Extend<Evidence> for EvidenceList {
    fn extend<I: IntoIterator<Item = Evidence>>(&mut self, iter: I) {
        for e in iter {
            self.push(e);
        }
    }
}

/// Tracking UIDs of the groups of one report, each written once: the
/// annotation's own if it is valid and no earlier group of the report has
/// it, else a new one (two annotations sharing a UID — a report loaded
/// twice by an older version — would make the report invalid).
#[derive(Debug, Clone, Default)]
pub struct TrackingUids(HashSet<String>);

impl TrackingUids {
    pub fn distinct(&mut self, kept: Option<&str>) -> String {
        let uid = tracking_uid_or_new(kept);
        if self.0.insert(uid.clone()) {
            return uid;
        }
        loop {
            let uid = tracking_uid_or_new(None);
            if self.0.insert(uid.clone()) {
                return uid;
            }
        }
    }
}

/// What the evidence of a report says of an instance.
pub fn evidence_of(meta: &InstanceMeta) -> Evidence {
    Evidence {
        study_uid: meta.study_uid.clone(),
        series_uid: meta.series_uid.clone(),
        sop_class_uid: meta.sop_class_uid.clone(),
        sop_instance_uid: meta.sop_instance_uid.clone(),
    }
}

/// An image a value was measured on: its reference (with its frame for a
/// multi-frame instance) and its evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceImage {
    pub image: ImageRef,
    pub evidence: Evidence,
}

/// The image of frame `slice` of `stack`.
pub fn source_image(stack: &ImageStack, slice: usize) -> Option<SourceImage> {
    let f = stack.frames.get(slice)?;
    let meta = stack.meta(slice);
    let multiframe = meta.pixel.as_ref().is_some_and(|p| p.number_of_frames > 1);
    Some(SourceImage {
        image: ImageRef {
            sop_class_uid: meta.sop_class_uid.clone(),
            sop_instance_uid: meta.sop_instance_uid.clone(),
            frames: multiframe.then_some(f.frame).into_iter().collect(),
            segment: None,
            presentation: None,
        },
        evidence: evidence_of(meta),
    })
}

/// Frame of `stack` (of instance `sop_uid` only, if given) whose plane
/// passes closest to `point`: the PET slice holding the centre of a region,
/// the frame of the RT Dose shown.
pub fn nearest_frame(stack: &ImageStack, point: Vec3, sop_uid: Option<&str>) -> Option<usize> {
    (0..stack.len())
        .filter(|&i| sop_uid.is_none_or(|sop| stack.meta(i).sop_instance_uid == sop))
        .filter_map(|i| {
            let plane = stack.plane(i)?;
            let d = (point - plane.position).dot(plane.normal()).abs();
            d.is_finite().then_some((i, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Half the distance from image `slice` of `stack` to its neighbour, in mm:
/// how far from an image a measurement may lie and still be on it. Half
/// the slice thickness for a lone image, else half a millimetre.
pub fn half_step(stack: &ImageStack, slice: usize) -> f64 {
    let Some(plane) = stack.plane(slice) else {
        return 0.5;
    };
    let neighbour = if slice + 1 < stack.len() {
        Some(slice + 1)
    } else {
        slice.checked_sub(1)
    };
    let step = neighbour
        .and_then(|j| stack.plane(j))
        .map(|q| (q.position - plane.position).dot(plane.normal()).abs())
        .filter(|d| d.is_finite() && *d > 1e-6)
        .or(plane.slice_thickness.filter(|t| t.is_finite() && *t > 0.0));
    step.map_or(0.5, |d| d / 2.0)
}

/// The image of `stack` that `a` lies on (normals within 0.1°, within half
/// a step), the closest if several.
pub fn coplanar_slice(a: &Annotation, stack: &ImageStack) -> Option<usize> {
    let c = centroid(&a.points)?;
    (0..stack.len())
        .filter_map(|i| {
            let plane = stack.plane(i)?;
            on_plane(a, &plane, half_step(stack, i))
                .then(|| (i, (c - plane.position).dot(plane.normal()).abs()))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The MPR plane of image `plane` of the `plane_name` reconstruction of
/// series `base_series_uid`.
pub fn mpr_plane_ref(base_series_uid: &str, plane_name: &str, plane: &ImagePlane) -> MprPlaneRef {
    MprPlaneRef {
        base_series_uid: base_series_uid.to_owned(),
        plane_name: plane_name.to_owned(),
        normal: plane.normal(),
        right: plane.row_cosines.normalized(),
        down: plane.col_cosines.normalized(),
    }
}

/// An image plane along `p` through `origin`, of `spacing` (column, row)
/// mm: where a measurement off every slice is measured (geometry only).
pub fn plane_along(p: &MprPlaneRef, origin: Vec3, spacing: (f64, f64)) -> ImagePlane {
    ImagePlane {
        position: origin,
        row_cosines: p.right,
        col_cosines: p.down,
        row_spacing: spacing.1,
        col_spacing: spacing.0,
        slice_thickness: None,
    }
}

/// Where an annotation is measured.
#[derive(Debug, Clone)]
pub enum Drawn {
    /// On slice `slice` of a stored series.
    Native {
        stack: Arc<ImageStack>,
        slice: usize,
        frame: Option<Arc<DecodedFrame>>,
    },
    /// On image `slice` of the `plane_name` reconstruction of `base`.
    Mpr {
        stack: Arc<ImageStack>,
        slice: usize,
        frame: Option<Arc<DecodedFrame>>,
        base: Arc<ImageStack>,
        base_series_uid: String,
        plane_name: String,
    },
    /// On an MPR plane of `base` no open reconstruction shows: measured on
    /// the slice of `base` it lies on, if any (`frame` its values), else on
    /// its plane alone (lengths, angles, areas, no pixel values).
    OffSlice {
        base: Arc<ImageStack>,
        plane: MprPlaneRef,
        slice: Option<usize>,
        frame: Option<Arc<DecodedFrame>>,
    },
}

/// The plane, instance and values a [`Drawn`] annotation is measured with.
pub struct Measuring<'a> {
    pub plane: Option<ImagePlane>,
    pub meta: &'a InstanceMeta,
    pub frame: Option<&'a DecodedFrame>,
    /// The stack of `meta` (a PET shown alone is measured in its unit).
    pub stack: &'a ImageStack,
}

impl Drawn {
    /// What `a` is measured on; `None` when the stack has no such image.
    pub fn measuring(&self, a: &Annotation) -> Option<Measuring<'_>> {
        match self {
            Drawn::Native {
                stack,
                slice,
                frame,
            }
            | Drawn::Mpr {
                stack,
                slice,
                frame,
                ..
            } => (*slice < stack.len()).then(|| Measuring {
                plane: stack.plane(*slice),
                meta: stack.meta(*slice),
                frame: frame.as_deref(),
                stack,
            }),
            Drawn::OffSlice {
                base,
                plane,
                slice,
                frame,
            } => {
                if base.is_empty() {
                    return None;
                }
                Some(match slice.filter(|&s| s < base.len()) {
                    Some(s) => Measuring {
                        plane: base.plane(s),
                        meta: base.meta(s),
                        frame: frame.as_deref(),
                        stack: base,
                    },
                    None => {
                        let spacing = base
                            .plane(0)
                            .map_or((1.0, 1.0), |p| (p.col_spacing, p.row_spacing));
                        let origin = a.points.first().copied().unwrap_or_default();
                        Measuring {
                            plane: Some(plane_along(plane, origin, spacing)),
                            meta: base.meta(0),
                            frame: None,
                            stack: base,
                        }
                    }
                })
            }
        }
    }

    /// The base series of a measurement in patient space.
    fn base(&self) -> Option<&ImageStack> {
        match self {
            Drawn::Native { .. } => None,
            Drawn::Mpr { base, .. } | Drawn::OffSlice { base, .. } => Some(base),
        }
    }

    /// The MPR plane of a measurement in patient space.
    pub fn mpr_plane(&self, a: &Annotation) -> Option<MprPlaneRef> {
        match self {
            Drawn::Native { .. } => None,
            Drawn::Mpr {
                stack,
                slice,
                base_series_uid,
                plane_name,
                ..
            } => stack
                .plane(*slice)
                .map(|p| mpr_plane_ref(base_series_uid, plane_name, &p))
                .or_else(|| a.mpr_plane.clone()),
            Drawn::OffSlice { plane, .. } => Some(plane.clone()),
        }
    }
}

/// Why an annotation is not in a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordError {
    /// Its series (or the series of its MPR plane) is not open.
    NotOpen,
    /// Read back from a report and placed on no image.
    Unplaced,
    /// Drawn on an MPR plane of a series without a patient frame of
    /// reference: `SCOORD3D` cannot be written.
    NoFrameOfReference,
    /// Its group cannot be written (degenerate points…).
    Rejected,
}

/// Functional statistics shown but not written, and why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Withheld {
    /// A PET fused in the measurement's cell is hidden or still loading.
    PetNotShown,
    /// A dose overlaid in the measurement's cell is hidden or still loading.
    DoseNotShown,
    /// A dose error map: PS3.16 has no concept for it.
    DoseError,
    /// A region (or probe) on an MPR plane no open reconstruction shows
    /// and no native slice holds: measured on its plane alone, without
    /// pixel values.
    PlaneOnly,
}

/// The functional statistics of a region as the report writes them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SrFunctional {
    pub stats: Vec<SrStats>,
    /// The instances they were measured on.
    pub evidence: Vec<Evidence>,
    pub withheld: Vec<Withheld>,
}

/// What the report says of the PET and dose read in a measurement: the
/// statistics of a region (a probe has none), in the unit shown — SUVbw
/// when the PET's SUV is trusted, else Bq/ml; a dose in Gy — each with the
/// instance it was read on. Only what the measurement's cell shows.
pub fn functional_for_sr(
    kind: oxideviewer_core::annotation::AnnotationKind,
    f: &FunctionalStats,
) -> SrFunctional {
    let mut out = SrFunctional::default();
    if !kind.is_region() {
        return out;
    }
    let mut push = |quantity: FunctionalQuantity, stats, source: &SourceImage| {
        if quantity.is_written() && !out.evidence.contains(&source.evidence) {
            out.evidence.push(source.evidence.clone());
        }
        out.stats.push(SrStats {
            quantity,
            stats,
            source: source.image.clone(),
        });
    };
    if let Some(PetReading {
        value: OverlayValue::Region(s),
        scale,
        source: Some(source),
    }) = f.pet.as_ref().filter(|_| !f.pet_withheld)
    {
        let quantity = match scale.unit {
            DisplayUnit::SuvBw => Some(FunctionalQuantity::Suvbw),
            DisplayUnit::BqMl => Some(FunctionalQuantity::Activity),
            _ => None,
        };
        if let Some(quantity) = quantity {
            let k = scale.factor;
            let stats = oxideviewer_core::fusion::VolumeStats {
                min: (s.min * k).min(s.max * k),
                max: (s.min * k).max(s.max * k),
                mean: s.mean * k,
                std_dev: s.std_dev * k.abs(),
                voxels: s.voxels,
            };
            push(quantity, stats, source);
        }
    }
    if let Some(DoseReading {
        value: OverlayValue::Region(s),
        units,
        error,
        source: Some(source),
        ..
    }) = f.dose.as_ref().filter(|_| !f.dose_withheld)
    {
        if *error {
            push(FunctionalQuantity::DoseError, *s, source);
        } else if *units == DoseUnits::Gy {
            push(FunctionalQuantity::Dose, *s, source);
        }
    }
    if f.pet_withheld {
        out.withheld.push(Withheld::PetNotShown);
    }
    if f.dose_withheld {
        out.withheld.push(Withheld::DoseNotShown);
    } else if matches!(
        &f.dose,
        Some(DoseReading {
            value: OverlayValue::Region(_),
            error: true,
            ..
        })
    ) {
        out.withheld.push(Withheld::DoseError);
    }
    out
}

/// Why a measurement is not in a report, said to the user.
pub fn record_error_text(e: RecordError) -> &'static str {
    match e {
        RecordError::NotOpen => tr("série non ouverte"),
        RecordError::Unplaced => tr("non placée"),
        RecordError::NoFrameOfReference => tr("série sans repère patient"),
        RecordError::Rejected => tr("forme invalide"),
    }
}

/// What a report left out, said after its message: ` (n mesure(s) non
/// incluse(s) : why ; statistiques TEP non incluses : TEP non affichée)`,
/// empty when nothing was.
pub fn report_note(skipped: &[RecordError], withheld: &[Withheld]) -> String {
    let mut reasons: Vec<RecordError> = skipped.to_vec();
    reasons.sort();
    reasons.dedup();
    let mut parts: Vec<String> = reasons
        .into_iter()
        .map(|why| {
            let n = skipped.iter().filter(|e| **e == why).count();
            trf(
                "{n} mesure(s) non incluse(s) : {why}",
                &[
                    ("n", n.to_string()),
                    ("why", record_error_text(why).to_owned()),
                ],
            )
        })
        .collect();
    let mut withheld = withheld.to_vec();
    withheld.sort();
    withheld.dedup();
    parts.extend(withheld.into_iter().map(|w| {
        match w {
            Withheld::PetNotShown => tr("statistiques TEP non incluses : TEP non affichée"),
            Withheld::DoseNotShown => tr("statistiques de dose non incluses : dose non affichée"),
            Withheld::DoseError => {
                tr("statistiques d'écart de dose non incluses : aucun concept DICOM ne les décrit")
            }
            Withheld::PlaneOnly => tr("statistiques non incluses : plan MPR fermé"),
        }
        .to_owned()
    }));
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(" ; "))
    }
}

/// One annotation as a report holds it.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub record: AnnotationRecord,
    pub group: oxideviewer_core::sr::ContentItem,
    /// Instances it refers to: its image, or every image of the series its
    /// MPR plane was reconstructed from, then the sources of its PET and
    /// dose statistics.
    pub evidence: Vec<Evidence>,
    /// Instance whose patient and study the report takes.
    pub source: InstanceMeta,
    pub withheld: Vec<Withheld>,
}

/// What a report says about `a`, measured where `drawn` says, with the
/// PET and dose its cell shows; its tracking UID is kept, or created
/// (`record.tracking_uid`, for the caller to keep).
pub fn annotation_record(
    a: &Annotation,
    drawn: &Drawn,
    functional: &FunctionalStats,
) -> Result<Recorded, RecordError> {
    use oxideviewer_core::sr::tid1500::annotation_group;
    if a.unplaced.is_some() {
        return Err(RecordError::Unplaced);
    }
    let m = drawn.measuring(a).ok_or(RecordError::NotOpen)?;
    let values = m
        .frame
        .filter(|f| !f.values.is_empty())
        .map(|f| (f.values.as_slice(), f.width, f.height));
    let measurement = measure(a, m.plane.as_ref(), values);
    let (region, points, mut evidence, source) = match drawn {
        Drawn::Native { stack, slice, .. } => {
            let image = source_image(stack, *slice).ok_or(RecordError::NotOpen)?;
            let points = a
                .points
                .iter()
                .map(|&w| world_to_image(m.plane.as_ref(), w))
                .collect();
            (
                RegionRef::Image(image.image),
                RecordPoints::Image(points),
                {
                    let mut evidence = EvidenceList::default();
                    evidence.push(image.evidence);
                    evidence
                },
                stack.meta(*slice).clone(),
            )
        }
        Drawn::Mpr { .. } | Drawn::OffSlice { .. } => {
            let base = drawn
                .base()
                .filter(|b| !b.is_empty())
                .ok_or(RecordError::NotOpen)?;
            let first = base.meta(0);
            let frame_of_reference_uid = first
                .frame_of_reference_uid
                .clone()
                .filter(|uid| !uid.trim().is_empty())
                .ok_or(RecordError::NoFrameOfReference)?;
            let mut evidence = EvidenceList::default();
            evidence.extend((0..base.len()).map(|i| evidence_of(base.meta(i))));
            (
                RegionRef::Patient {
                    frame_of_reference_uid,
                    plane: drawn.mpr_plane(a),
                },
                RecordPoints::Patient(a.points.clone()),
                evidence,
                first.clone(),
            )
        }
    };
    let functional = functional_for_sr(a.kind, functional);
    evidence.extend(functional.evidence);
    let evidence = evidence.into_vec();
    let modality = m
        .meta
        .raw
        .str(dicom_dictionary_std::tags::MODALITY)
        .unwrap_or_default();
    let dose_type = (modality.trim() == "RTDOSE")
        .then(|| oxideviewer_core::rtdose::DoseInfo::from_instance(m.meta).dose_type);
    let record = AnnotationRecord {
        kind: a.kind,
        label: a.label.clone(),
        region,
        points,
        measurement: Some(measurement),
        calibrated: m.plane.is_some(),
        modality,
        value_units: value_units(m.meta),
        dose_type,
        functional: functional.stats,
        tracking_uid: Some(tracking_uid_or_new(a.tracking_uid.as_deref())),
    };
    let mut withheld = functional.withheld;
    // The values of a dose error map shown alone: no quantity describes
    // them, as for its statistics over a fused image.
    let values_withheld = match &record.measurement {
        Some(Measurement::Roi(stats)) => stats.pixels > 0,
        Some(Measurement::Probe { .. }) => true,
        _ => false,
    };
    if record.values_are_dose_error() && values_withheld && !withheld.contains(&Withheld::DoseError)
    {
        withheld.push(Withheld::DoseError);
    }
    // On a plane alone: an area, no pixel values; said.
    if matches!(drawn, Drawn::OffSlice { slice: None, .. })
        && (a.kind.is_region() || a.kind == oxideviewer_core::annotation::AnnotationKind::Probe)
    {
        withheld.push(Withheld::PlaneOnly);
    }
    let group = annotation_group(&record).map_err(|_: GroupError| RecordError::Rejected)?;
    Ok(Recorded {
        record,
        group,
        evidence,
        source,
        withheld,
    })
}

/// Annotation of a reported measurement on `stack` (series `series_uid`),
/// if the referenced image is part of it; `None` for a measurement in
/// patient space ([`place_in_patient_space`]).
pub fn reported_annotation(
    r: &ReportedAnnotation,
    series_uid: &str,
    stack: &ImageStack,
) -> Option<Annotation> {
    let (Some(image), RecordPoints::Image(points)) = (r.image(), &r.points) else {
        return None;
    };
    let frame = image.frames.first().copied().unwrap_or(1);
    let slice = slice_of(stack, &image.sop_instance_uid, frame)?;
    let plane = stack.plane(slice);
    Some(Annotation {
        id: 0,
        kind: r.kind,
        series_uid: series_uid.to_owned(),
        sop_uid: image.sop_instance_uid.clone(),
        frame,
        slice,
        points: points
            .iter()
            .map(|&p| image_to_world(plane.as_ref(), p))
            .collect(),
        label: r.label.clone(),
        tracking_uid: r.tracking_uid.clone(),
        ..Default::default()
    })
}

/// An image series of the study, as placement reads it.
#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
    pub series_uid: &'a str,
    pub stack: &'a ImageStack,
}

/// Where a measurement in patient space goes (decision 3 of BF-05).
#[derive(Debug, Clone, PartialEq)]
pub enum Placement {
    /// On this slice of a series of its frame of reference.
    Slice {
        series_uid: String,
        slice: usize,
    },
    /// On this MPR plane of `base_series_uid`.
    Plane(MprPlaneRef),
    Unplaced(Unplaced),
}

/// Grid planes: name, normal, right and down, as `core::volume::MprPlane`.
fn grid_planes() -> [(&'static str, Vec3, Vec3); 3] {
    let (x, y, z) = (
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
    );
    [
        ("Axial", x, y),
        ("Coronal", x, z.scale(-1.0)),
        ("Sagittal", y, z.scale(-1.0)),
    ]
}

/// The plane through `points` (of unit `normal`) as an MPR plane of
/// `base`: a grid plane when its normal is within 0.1° of one, else an
/// « Oblique » one whose rows follow the measurement's longest extent.
fn plane_through(base: &str, normal: Vec3, points: &[Vec3]) -> MprPlaneRef {
    let cos = oxideviewer_core::annotation::COPLANAR_DEGREES
        .to_radians()
        .cos();
    for (name, right, down) in grid_planes() {
        let n = right.cross(down);
        if n.dot(normal).abs() >= cos {
            return MprPlaneRef {
                base_series_uid: base.to_owned(),
                plane_name: name.to_owned(),
                normal: n,
                right,
                down,
            };
        }
    }
    let p0 = points.first().copied().unwrap_or_default();
    let far = points
        .iter()
        .copied()
        .max_by(|a, b| (*a - p0).norm().total_cmp(&(*b - p0).norm()))
        .unwrap_or(p0);
    let along = far - p0;
    let right = (along - normal.scale(along.dot(normal))).normalized();
    let down = normal.cross(right).normalized();
    MprPlaneRef {
        base_series_uid: base.to_owned(),
        plane_name: "Oblique".to_owned(),
        normal: right.cross(down),
        right,
        down,
    }
}

/// Whether `point` is inside the volume of `stack`: within half a step of
/// its nearest image, inside that image.
fn contains(stack: &ImageStack, point: Vec3) -> bool {
    let Some(i) = nearest_frame(stack, point, None) else {
        return false;
    };
    let (Some(plane), Some(pixel)) = (stack.plane(i), stack.meta(i).pixel.as_ref()) else {
        return false;
    };
    let d = (point - plane.position).dot(plane.normal()).abs();
    let (c, r) = world_to_image(Some(&plane), point);
    d <= half_step(stack, i)
        && (0.0..=f64::from(pixel.columns)).contains(&c)
        && (0.0..=f64::from(pixel.rows)).contains(&r)
}

/// Where a measurement read in patient space (`points` in frame of
/// reference `frame_uid`, its MPR plane if the report says it) goes among
/// the image series of the study (decision 3 of BF-05):
/// - with the plane of a base in the study, on that MPR plane;
/// - else on a slice of a series of its frame of reference it lies on;
/// - else, when its points span a plane, on that plane of the series of
///   its frame of reference that holds them;
/// - else nowhere, and why.
pub fn place_in_patient_space(
    points: &[Vec3],
    frame_uid: &str,
    plane: Option<&MprPlaneRef>,
    candidates: &[Candidate],
) -> Placement {
    if let Some(p) = plane
        && candidates.iter().any(|c| c.series_uid == p.base_series_uid)
    {
        return Placement::Plane(p.clone());
    }
    let of_frame: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| {
            !c.stack.is_empty()
                && c.stack.meta(0).frame_of_reference_uid.as_deref() == Some(frame_uid)
        })
        .collect();
    if of_frame.is_empty() {
        return Placement::Unplaced(Unplaced::NoSeries);
    }
    let probe = Annotation {
        points: points.to_vec(),
        mpr_plane: plane.cloned(),
        ..Annotation::default()
    };
    for c in &of_frame {
        if let Some(slice) = coplanar_slice(&probe, c.stack) {
            return Placement::Slice {
                series_uid: c.series_uid.to_owned(),
                slice,
            };
        }
    }
    let Some(normal) = plane
        .map(|p| p.normal.normalized())
        .or_else(|| plane_normal(points))
    else {
        return Placement::Unplaced(Unplaced::NoPlane);
    };
    let Some(c) = of_frame
        .iter()
        .find(|c| points.iter().all(|&q| contains(c.stack, q)))
    else {
        return Placement::Unplaced(Unplaced::Outside);
    };
    Placement::Plane(match plane {
        Some(p) => MprPlaneRef {
            base_series_uid: c.series_uid.to_owned(),
            ..p.clone()
        },
        None => plane_through(c.series_uid, normal, points),
    })
}

/// The annotation of a measurement read in patient space, where
/// `placement` puts it (`stack_of` gives the stack of a candidate series).
pub fn placed_annotation<'a>(
    r: &ReportedAnnotation,
    placement: &Placement,
    stack_of: impl Fn(&str) -> Option<&'a ImageStack>,
) -> Option<Annotation> {
    let RecordPoints::Patient(points) = &r.points else {
        return None;
    };
    let mut a = Annotation {
        kind: r.kind,
        points: points.clone(),
        label: r.label.clone(),
        tracking_uid: r.tracking_uid.clone(),
        ..Annotation::default()
    };
    let on = |a: &mut Annotation, series_uid: &str, stack: &ImageStack, slice: usize| {
        a.series_uid = series_uid.to_owned();
        a.slice = slice;
        a.sop_uid = stack.meta(slice).sop_instance_uid.clone();
        a.frame = stack.frames[slice].frame;
    };
    match placement {
        Placement::Slice { series_uid, slice } => {
            let stack = stack_of(series_uid).filter(|s| *slice < s.len())?;
            on(&mut a, series_uid, stack, *slice);
        }
        Placement::Plane(p) => {
            let stack = stack_of(&p.base_series_uid).filter(|s| !s.is_empty())?;
            // The slice level of its centre: what the list shows.
            let slice = centroid(points)
                .and_then(|c| nearest_frame(stack, c, None))
                .unwrap_or(0);
            on(&mut a, &p.base_series_uid, stack, slice);
            a.mpr_plane = Some(p.clone());
        }
        Placement::Unplaced(why) => a.unplaced = Some(*why),
    }
    Some(a)
}

/// `a` moved onto the image of `stack` (series `series_uid`, an MPR
/// reconstruction) it lies on; `false` if it lies on none.
pub fn move_onto(a: &mut Annotation, series_uid: &str, stack: &ImageStack) -> bool {
    let Some(slice) = coplanar_slice(a, stack) else {
        return false;
    };
    a.series_uid = series_uid.to_owned();
    a.slice = slice;
    a.sop_uid = stack.meta(slice).sop_instance_uid.clone();
    a.frame = stack.frames[slice].frame;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, set_lang};
    use oxideviewer_core::annotation::AnnotationKind;
    use oxideviewer_core::fusion::VolumeStats;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::pet::PetScale;
    use oxideviewer_core::sr::tid1500::{
        annotations_from_report, measurement_report, read_annotations,
    };
    use oxideviewer_core::volume::{MprPlane, Volume, reslice_stack};
    use serde_json::{Value, json};

    /// An axial series `series` of `slices` images of `n × n` 1 mm pixels,
    /// 2 mm apart from z = 0, in frame of reference `frame` (none if empty).
    fn series(series: &str, slices: usize, n: u16, frame: &str, modality: &str) -> ImageStack {
        series_with(series, slices, n, frame, modality, json!({}))
    }

    /// [`series`] with the attributes of `extra` (a DICOM JSON object).
    fn series_with(
        series: &str,
        slices: usize,
        n: u16,
        frame: &str,
        modality: &str,
        extra: Value,
    ) -> ImageStack {
        let instances = (0..slices)
            .map(|k| {
                let mut ds = json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": [series]},
                    "00080018": {"vr": "UI", "Value": [format!("{series}.{k}")]},
                    "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
                    "00080060": {"vr": "CS", "Value": [modality]},
                    "00280010": {"vr": "US", "Value": [n]},
                    "00280011": {"vr": "US", "Value": [n]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": [0.0, 0.0, 2.0 * k as f64]},
                    "00200037": {"vr": "DS", "Value": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]},
                    "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                });
                if !frame.is_empty() {
                    ds["00200052"] = json!({"vr": "UI", "Value": [frame]});
                }
                for (key, value) in extra.as_object().into_iter().flatten() {
                    ds[key] = value.clone();
                }
                InstanceMeta::from_json(&DicomJson::from_value(ds).unwrap()).unwrap()
            })
            .collect();
        ImageStack::from_series(instances)
    }

    /// Two axial 4 × 4 CT slices at z = 0 and 2, 0.5 mm pixels.
    fn stack() -> ImageStack {
        let instances = (0..2)
            .map(|k| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
                        "00080060": {"vr": "CS", "Value": ["CT"]},
                        "00280010": {"vr": "US", "Value": [4]},
                        "00280011": {"vr": "US", "Value": [4]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [0.0, 0.0, 2.0 * k as f64]},
                        "00200037": {"vr": "DS", "Value": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]},
                        "00280030": {"vr": "DS", "Value": [0.5, 0.5]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        ImageStack::from_series(instances)
    }

    fn frame(n: u32, value: f32) -> DecodedFrame {
        DecodedFrame {
            width: n,
            height: n,
            values: vec![value; (n * n) as usize],
            rgba: None,
            indices: None,
            min: value,
            max: value,
        }
    }

    /// The coronal reconstruction of `base` (zeros).
    fn coronal(base: &ImageStack) -> Arc<ImageStack> {
        let n = base.meta(0).pixel.as_ref().unwrap().columns as usize;
        let zeros = vec![0.0f32; n * n];
        let frames: Vec<&[f32]> = (0..base.len()).map(|_| zeros.as_slice()).collect();
        let volume = Volume::from_stack(base, &frames, usize::MAX).unwrap();
        Arc::new(reslice_stack(&volume, MprPlane::Coronal, base.meta(0)))
    }

    /// A length drawn on image `slice` of `stack`, from image point `p` to `q`.
    fn length_on(
        stack: &ImageStack,
        series_uid: &str,
        slice: usize,
        p: (f64, f64),
        q: (f64, f64),
    ) -> Annotation {
        let plane = stack.plane(slice);
        Annotation {
            id: 7,
            kind: AnnotationKind::Length,
            series_uid: series_uid.into(),
            sop_uid: stack.meta(slice).sop_instance_uid.clone(),
            frame: 1,
            slice,
            points: vec![
                image_to_world(plane.as_ref(), p),
                image_to_world(plane.as_ref(), q),
            ],
            ..Annotation::default()
        }
    }

    fn mpr(base: &Arc<ImageStack>, stack: &Arc<ImageStack>, slice: usize) -> Drawn {
        Drawn::Mpr {
            stack: stack.clone(),
            slice,
            frame: None,
            base: base.clone(),
            base_series_uid: base.meta(0).series_uid.clone(),
            plane_name: "Coronal".into(),
        }
    }

    #[test]
    fn annotation_survives_a_report_roundtrip() {
        let stack = Arc::new(stack());
        let a = Annotation {
            id: 7,
            kind: AnnotationKind::Length,
            series_uid: "2".into(),
            sop_uid: "3.1".into(),
            frame: 1,
            slice: 1,
            points: vec![Vec3::new(0.25, 0.25, 2.0), Vec3::new(1.25, 0.75, 2.0)],
            label: "Aorte".into(),
            ..Default::default()
        };
        let drawn = Drawn::Native {
            stack: stack.clone(),
            slice: 1,
            frame: Some(Arc::new(frame(4, 40.0))),
        };
        let recorded = annotation_record(&a, &drawn, &FunctionalStats::default()).unwrap();
        let record = &recorded.record;
        assert_eq!(recorded.evidence.len(), 1);
        assert_eq!(recorded.evidence[0].sop_instance_uid, "3.1");
        assert_eq!(record.modality, "CT");
        assert_eq!(
            record.image().unwrap().frames,
            Vec::<u32>::new(),
            "single-frame images have no frame number"
        );
        let root = measurement_report(None, &record.images(), vec![recorded.group.clone()]);
        let reported = annotations_from_report(&root);
        let back = reported_annotation(&reported[0], "2", &stack).unwrap();
        assert_eq!(
            (back.slice, back.label.as_str(), back.kind),
            (1, "Aorte", a.kind)
        );
        // The tracking UID created is read back: the next report keeps it.
        assert!(record.tracking_uid.is_some());
        assert_eq!(back.tracking_uid, record.tracking_uid);
        let again = annotation_record(&back, &drawn, &FunctionalStats::default()).unwrap();
        assert_eq!(again.record.tracking_uid, record.tracking_uid);
        for (p, q) in back.points.iter().zip(&a.points) {
            assert!((*p - *q).norm() < 1e-4, "{p:?} != {q:?}");
        }
        let elsewhere = ReportedAnnotation {
            region: RegionRef::Image(ImageRef {
                sop_instance_uid: "9.9".into(),
                ..reported[0].image().unwrap().clone()
            }),
            ..reported[0].clone()
        };
        assert!(reported_annotation(&elsewhere, "2", &stack).is_none());
    }

    #[test]
    fn an_mpr_measurement_is_recorded_in_patient_space() {
        let base = Arc::new(series("5", 8, 16, "1.9", "CT"));
        let planes = coronal(&base);
        let a = length_on(&planes, "mpr:Coronal:5", 6, (2.0, 3.0), (12.0, 3.0));
        let recorded =
            annotation_record(&a, &mpr(&base, &planes, 6), &FunctionalStats::default()).unwrap();
        let RegionRef::Patient {
            frame_of_reference_uid,
            plane: Some(plane),
        } = &recorded.record.region
        else {
            panic!("{:?}", recorded.record.region);
        };
        assert_eq!(frame_of_reference_uid, "1.9");
        assert_eq!(
            (plane.base_series_uid.as_str(), plane.plane_name.as_str()),
            ("5", "Coronal")
        );
        assert!((plane.normal.dot(Vec3::new(0.0, 1.0, 0.0)).abs() - 1.0).abs() < 1e-9);
        assert_eq!(
            recorded.record.points,
            RecordPoints::Patient(a.points.clone())
        );
        assert_eq!(
            recorded.record.measurement,
            Some(oxideviewer_core::annotation::Measurement::Length(10.0))
        );
        // The evidence lists every image of the base, the synthetic ones none.
        let sops: Vec<&str> = recorded
            .evidence
            .iter()
            .map(|e| e.sop_instance_uid.as_str())
            .collect();
        assert_eq!(sops, (0..8).map(|k| format!("5.{k}")).collect::<Vec<_>>());
        assert_eq!(recorded.source.series_uid, "5");
        assert!(recorded.record.images().is_empty());

        // Read back while the MPR is closed: on that plane of the base.
        let root = measurement_report(None, &[], vec![recorded.group]);
        let reading = read_annotations(&root);
        assert!(reading.skipped.is_empty());
        let r = &reading.annotations[0];
        let RegionRef::Patient {
            frame_of_reference_uid,
            plane,
        } = &r.region
        else {
            panic!()
        };
        let RecordPoints::Patient(points) = &r.points else {
            panic!()
        };
        let candidates = [Candidate {
            series_uid: "5",
            stack: &base,
        }];
        let placement =
            place_in_patient_space(points, frame_of_reference_uid, plane.as_ref(), &candidates);
        assert!(
            matches!(&placement, Placement::Plane(p) if p.plane_name == "Coronal" && p.base_series_uid == "5")
        );
        let mut back =
            placed_annotation(r, &placement, |uid| (uid == "5").then_some(&*base)).unwrap();
        assert!(back.is_off_slice());
        assert_eq!(back.series_uid, "5");
        assert_eq!(back.tracking_uid, recorded.record.tracking_uid);
        for (p, q) in back.points.iter().zip(&a.points) {
            assert!((*p - *q).norm() < 1e-3, "{p:?} != {q:?}");
        }
        // Off every slice of the axial base, measured on its plane alone.
        let off = Drawn::OffSlice {
            base: base.clone(),
            plane: back.mpr_plane.clone().unwrap(),
            slice: coplanar_slice(&back, &base),
            frame: None,
        };
        assert!(matches!(off, Drawn::OffSlice { slice: None, .. }));
        let again = annotation_record(&back, &off, &FunctionalStats::default()).unwrap();
        assert_eq!(again.record.measurement, recorded.record.measurement);
        assert_eq!(again.record.tracking_uid, recorded.record.tracking_uid);
        assert!(
            matches!(&again.record.region, RegionRef::Patient { plane: Some(p), .. } if p.plane_name == "Coronal")
        );
        // The MPR opened: onto its image there.
        assert!(move_onto(&mut back, "mpr:Coronal:5", &planes));
        assert_eq!((back.series_uid.as_str(), back.slice), ("mpr:Coronal:5", 6));
        assert_eq!(back.sop_uid, planes.meta(6).sop_instance_uid);
        assert!(!back.is_off_slice());
    }

    #[test]
    fn a_region_on_a_closed_mpr_plane_says_its_statistics_are_left_out() {
        // Review of 2026-11-20: written with its area only, and no word.
        let base = Arc::new(series("5", 8, 16, "1.9", "CT"));
        let planes = coronal(&base);
        let mut a = length_on(&planes, "mpr:Coronal:5", 6, (2.0, 3.0), (12.0, 8.0));
        let plane = mpr_plane_ref("5", "Coronal", &planes.plane(6).unwrap());
        a.series_uid = "5".into();
        a.mpr_plane = Some(plane.clone());
        assert!(a.is_off_slice());
        let off = Drawn::OffSlice {
            base: base.clone(),
            plane,
            slice: None,
            frame: None,
        };
        let length = annotation_record(&a, &off, &FunctionalStats::default()).unwrap();
        assert!(length.withheld.is_empty());
        a.kind = AnnotationKind::RectangleRoi;
        let rect = annotation_record(&a, &off, &FunctionalStats::default()).unwrap();
        assert_eq!(rect.withheld, [Withheld::PlaneOnly]);
        set_lang(Lang::Fr);
        assert!(
            report_note(&[], &rect.withheld).contains("plan MPR fermé"),
            "{}",
            report_note(&[], &rect.withheld)
        );
    }

    #[test]
    fn an_mpr_measurement_needs_a_frame_of_reference() {
        let base = Arc::new(series("5", 8, 16, "", "CT"));
        let planes = coronal(&base);
        let a = length_on(&planes, "mpr:Coronal:5", 6, (2.0, 3.0), (12.0, 3.0));
        assert_eq!(
            annotation_record(&a, &mpr(&base, &planes, 6), &FunctionalStats::default()).err(),
            Some(RecordError::NoFrameOfReference)
        );
        let unplaced = Annotation {
            unplaced: Some(Unplaced::NoSeries),
            ..a
        };
        assert_eq!(
            annotation_record(
                &unplaced,
                &mpr(&base, &planes, 6),
                &FunctionalStats::default()
            )
            .err(),
            Some(RecordError::Unplaced)
        );
    }

    fn region(max: f64) -> OverlayValue {
        OverlayValue::Region(VolumeStats {
            min: 1.0,
            max,
            mean: 2.0,
            std_dev: 0.5,
            voxels: 9,
        })
    }

    fn source(sop: &str, frame: Option<u32>) -> SourceImage {
        SourceImage {
            image: ImageRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.128".into(),
                sop_instance_uid: sop.into(),
                frames: frame.into_iter().collect(),
                segment: None,
                presentation: None,
            },
            evidence: Evidence {
                study_uid: "1".into(),
                series_uid: format!("{sop}.s"),
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.128".into(),
                sop_instance_uid: sop.into(),
            },
        }
    }

    fn pet(unit: DisplayUnit, factor: f64) -> PetReading {
        PetReading {
            value: region(8.0),
            scale: PetScale { unit, factor },
            source: Some(source("8.1", None)),
        }
    }

    fn dose(error: bool) -> DoseReading {
        DoseReading {
            value: region(64.0),
            reference: Some(60.0),
            units: DoseUnits::Gy,
            error,
            source: Some(source("9.1", Some(12))),
        }
    }

    #[test]
    fn functional_statistics_follow_what_is_shown() {
        let shown = FunctionalStats {
            pet: Some(pet(DisplayUnit::SuvBw, 0.5)),
            dose: Some(dose(false)),
            ..FunctionalStats::default()
        };
        let sr = functional_for_sr(AnnotationKind::PolygonRoi, &shown);
        assert_eq!(sr.withheld, []);
        assert_eq!(sr.stats.len(), 2);
        // SUVbw: the PET's values scaled as shown.
        assert_eq!(sr.stats[0].quantity, FunctionalQuantity::Suvbw);
        assert_eq!(
            (
                sr.stats[0].stats.min,
                sr.stats[0].stats.max,
                sr.stats[0].stats.mean,
                sr.stats[0].stats.std_dev
            ),
            (0.5, 4.0, 1.0, 0.25)
        );
        assert_eq!(sr.stats[0].source.sop_instance_uid, "8.1");
        assert_eq!(sr.stats[1].quantity, FunctionalQuantity::Dose);
        assert_eq!(sr.stats[1].stats.max, 64.0);
        assert_eq!(sr.stats[1].source.frames, [12]);
        // Both sources in the evidence.
        let sops: Vec<&str> = sr
            .evidence
            .iter()
            .map(|e| e.sop_instance_uid.as_str())
            .collect();
        assert_eq!(sops, ["8.1", "9.1"]);

        // Without a SUV: the activity concentration, unscaled.
        let bq = functional_for_sr(
            AnnotationKind::EllipseRoi,
            &FunctionalStats {
                pet: Some(pet(DisplayUnit::BqMl, 1.0)),
                ..FunctionalStats::default()
            },
        );
        assert_eq!(bq.stats[0].quantity, FunctionalQuantity::Activity);
        assert_eq!(bq.stats[0].stats.max, 8.0);
        // Counts: nothing written.
        let counts = functional_for_sr(
            AnnotationKind::EllipseRoi,
            &FunctionalStats {
                pet: Some(pet(DisplayUnit::Counts, 1.0)),
                ..FunctionalStats::default()
            },
        );
        assert!(counts.stats.is_empty() && counts.evidence.is_empty());

        // A dose error: passed as such (the core never writes it), said.
        let error = functional_for_sr(
            AnnotationKind::RectangleRoi,
            &FunctionalStats {
                dose: Some(dose(true)),
                ..FunctionalStats::default()
            },
        );
        assert_eq!(error.stats[0].quantity, FunctionalQuantity::DoseError);
        assert!(
            error.evidence.is_empty(),
            "a source of nothing written is no evidence"
        );
        assert_eq!(error.withheld, [Withheld::DoseError]);

        // Hidden (or loading) in the measurement's cell: not written, said.
        let hidden = functional_for_sr(
            AnnotationKind::PolygonRoi,
            &FunctionalStats {
                pet_withheld: true,
                dose_withheld: true,
                ..shown.clone()
            },
        );
        assert!(hidden.stats.is_empty() && hidden.evidence.is_empty());
        assert_eq!(
            hidden.withheld,
            [Withheld::PetNotShown, Withheld::DoseNotShown]
        );

        // A probe, a length: no statistics.
        for kind in [AnnotationKind::Probe, AnnotationKind::Length] {
            assert_eq!(functional_for_sr(kind, &shown), SrFunctional::default());
        }
    }

    #[test]
    fn evidence_and_tracking_uids_are_each_written_once() {
        let e = |sop: &str| Evidence {
            study_uid: "1".into(),
            series_uid: "2".into(),
            sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".into(),
            sop_instance_uid: sop.into(),
        };
        let mut evidence = EvidenceList::default();
        evidence.extend(["3", "1", "3", "2", "1"].map(e));
        let sops: Vec<String> = evidence
            .into_vec()
            .into_iter()
            .map(|e| e.sop_instance_uid)
            .collect();
        assert_eq!(sops, ["3", "1", "2"], "in the order first met");
        // Review of 2026-11-20: two annotations sharing a tracking UID (a
        // report loaded twice) wrote it twice.
        let mut uids = TrackingUids::default();
        assert_eq!(uids.distinct(Some("2.25.7")), "2.25.7");
        let second = uids.distinct(Some("2.25.7"));
        assert_ne!(second, "2.25.7");
        assert!(second.starts_with("2.25."));
        assert_ne!(uids.distinct(None), second);
        assert_ne!(uids.distinct(Some("01.2")), "01.2", "invalid: a new one");
    }

    #[test]
    fn a_dose_error_map_shown_alone_writes_no_dose() {
        // Review of 2026-11-20: Dose Units GY made a probe on an ERROR
        // instance an « Absorbed Dose ».
        let errors = json!({
            "30040002": {"vr": "CS", "Value": ["GY"]},
            "30040004": {"vr": "CS", "Value": ["ERROR"]}
        });
        let stack = Arc::new(series_with("15", 3, 8, "1.9", "RTDOSE", errors));
        let drawn = Drawn::Native {
            stack: stack.clone(),
            slice: 1,
            frame: Some(Arc::new(frame(8, -1.5))),
        };
        let mut probe = length_on(&stack, "15", 1, (2.5, 2.5), (2.5, 2.5));
        probe.kind = AnnotationKind::Probe;
        probe.points.truncate(1);
        let mut rect = length_on(&stack, "15", 1, (1.0, 1.0), (6.0, 6.0));
        rect.kind = AnnotationKind::RectangleRoi;
        for a in [probe, rect] {
            let recorded = annotation_record(&a, &drawn, &FunctionalStats::default()).unwrap();
            assert_eq!(
                recorded.record.dose_type,
                Some(oxideviewer_core::rtdose::DoseType::Error)
            );
            let nums: Vec<&str> = recorded
                .group
                .children
                .iter()
                .filter(|c| matches!(c.value, oxideviewer_core::sr::ContentValue::Num(..)))
                .map(|c| c.concept.as_ref().map_or("", |c| c.meaning.as_str()))
                .collect();
            let expected: &[&str] = if a.kind == AnnotationKind::Probe {
                &[]
            } else {
                &["Area"]
            };
            assert_eq!(nums, expected, "{:?}", a.kind);
            assert_eq!(recorded.withheld, [Withheld::DoseError], "{:?}", a.kind);
        }
    }

    #[test]
    fn a_record_with_pet_statistics_cites_its_source() {
        let stack = Arc::new(series("5", 3, 8, "1.9", "CT"));
        let mut a = length_on(&stack, "5", 1, (1.0, 1.0), (6.0, 6.0));
        a.kind = AnnotationKind::RectangleRoi;
        let drawn = Drawn::Native {
            stack: stack.clone(),
            slice: 1,
            frame: Some(Arc::new(frame(8, 10.0))),
        };
        let shown = FunctionalStats {
            pet: Some(pet(DisplayUnit::SuvBw, 0.5)),
            ..FunctionalStats::default()
        };
        let recorded = annotation_record(&a, &drawn, &shown).unwrap();
        let sops: Vec<&str> = recorded
            .evidence
            .iter()
            .map(|e| e.sop_instance_uid.as_str())
            .collect();
        assert_eq!(sops, ["5.1", "8.1"]);
        assert_eq!(recorded.record.images().len(), 2);
        assert_eq!(recorded.record.functional.len(), 1);
    }

    #[test]
    fn nearest_frames_and_steps() {
        let stack = series("5", 4, 8, "1.9", "CT");
        assert_eq!(
            nearest_frame(&stack, Vec3::new(0.0, 0.0, 2.9), None),
            Some(1)
        );
        assert_eq!(
            nearest_frame(&stack, Vec3::new(0.0, 0.0, 3.1), None),
            Some(2)
        );
        assert_eq!(
            nearest_frame(&stack, Vec3::new(0.0, 0.0, 9.0), Some("5.0")),
            Some(0)
        );
        assert_eq!(
            nearest_frame(&stack, Vec3::new(0.0, 0.0, 9.0), Some("x")),
            None
        );
        assert_eq!(half_step(&stack, 0), 1.0);
        assert_eq!(half_step(&stack, 3), 1.0);
        let source = source_image(&stack, 2).unwrap();
        assert_eq!(source.image.sop_instance_uid, "5.2");
        assert!(source.image.frames.is_empty());
        assert_eq!(source.evidence.series_uid, "5");
    }

    /// A reported measurement in patient space.
    fn reported(points: Vec<Vec3>, plane: Option<MprPlaneRef>) -> (ReportedAnnotation, Vec<Vec3>) {
        (
            ReportedAnnotation {
                kind: AnnotationKind::PolygonRoi,
                label: String::new(),
                region: RegionRef::Patient {
                    frame_of_reference_uid: "1.9".into(),
                    plane,
                },
                points: RecordPoints::Patient(points.clone()),
                tracking_uid: None,
            },
            points,
        )
    }

    #[test]
    fn measurements_in_patient_space_are_placed_as_decision_3_says() {
        let axial = series("5", 8, 16, "1.9", "CT");
        let other = series("6", 8, 16, "2.9", "CT");
        let candidates = [
            Candidate {
                series_uid: "6",
                stack: &other,
            },
            Candidate {
                series_uid: "5",
                stack: &axial,
            },
        ];
        let stack_of = |uid: &str| match uid {
            "5" => Some(&axial),
            "6" => Some(&other),
            _ => None,
        };
        // On a slice of its frame of reference (within half a step): there.
        let triangle = |z: f64| {
            vec![
                Vec3::new(2.0, 2.0, z),
                Vec3::new(10.0, 2.0, z),
                Vec3::new(2.0, 9.0, z),
            ]
        };
        let (r, points) = reported(triangle(6.4), None);
        let placement = place_in_patient_space(&points, "1.9", None, &candidates);
        assert_eq!(
            placement,
            Placement::Slice {
                series_uid: "5".into(),
                slice: 3
            }
        );
        let a = placed_annotation(&r, &placement, stack_of).unwrap();
        assert_eq!(
            (a.series_uid.as_str(), a.slice, a.sop_uid.as_str()),
            ("5", 3, "5.3")
        );
        assert!(a.mpr_plane.is_none() && !a.is_off_slice());
        // A length across the slices, on none of them: no plane.
        let between = [Vec3::new(2.0, 2.0, 1.0), Vec3::new(2.0, 2.0, 9.0)];
        assert_eq!(
            place_in_patient_space(&between, "1.9", None, &candidates),
            Placement::Unplaced(Unplaced::NoPlane)
        );
        // A coronal triangle: on that plane of the series holding it.
        let coronal = vec![
            Vec3::new(2.0, 5.0, 2.0),
            Vec3::new(12.0, 5.0, 2.0),
            Vec3::new(2.0, 5.0, 10.0),
        ];
        let (r, points) = reported(coronal.clone(), None);
        let placement = place_in_patient_space(&points, "1.9", None, &candidates);
        let Placement::Plane(p) = &placement else {
            panic!("{placement:?}")
        };
        assert_eq!(
            (p.base_series_uid.as_str(), p.plane_name.as_str()),
            ("5", "Coronal")
        );
        assert!((p.normal - p.right.cross(p.down)).norm() < 1e-12);
        let a = placed_annotation(&r, &placement, stack_of).unwrap();
        assert!(a.is_off_slice());
        assert_eq!(a.series_uid, "5");
        // Tilted by 10°: an oblique plane of its own.
        let t = 10f64.to_radians();
        let oblique: Vec<Vec3> = coronal
            .iter()
            .map(|q| Vec3::new(q.x, 5.0 + (q.x - 2.0) * t.tan(), q.z))
            .collect();
        let Placement::Plane(p) = place_in_patient_space(&oblique, "1.9", None, &candidates) else {
            panic!()
        };
        assert_eq!(p.plane_name, "Oblique");
        assert!((p.normal.norm() - 1.0).abs() < 1e-12 && p.right.dot(p.down).abs() < 1e-12);
        for q in &oblique {
            assert!((*q - oblique[0]).dot(p.normal).abs() < 1e-9);
        }
        // Outside every series of its frame of reference.
        let far: Vec<Vec3> = coronal
            .iter()
            .map(|q| Vec3::new(q.x + 500.0, q.y, q.z))
            .collect();
        assert_eq!(
            place_in_patient_space(&far, "1.9", None, &candidates),
            Placement::Unplaced(Unplaced::Outside)
        );
        // No series of its frame of reference.
        let (r, points) = reported(coronal.clone(), None);
        let placement = place_in_patient_space(&points, "3.9", None, &candidates);
        assert_eq!(placement, Placement::Unplaced(Unplaced::NoSeries));
        let a = placed_annotation(&r, &placement, stack_of).unwrap();
        assert_eq!(a.unplaced, Some(Unplaced::NoSeries));
        assert!(a.is_off_slice());
        // With the MPR plane of a base of the study: that plane, whatever lies
        // under it.
        let plane = MprPlaneRef {
            base_series_uid: "6".into(),
            plane_name: "Axial".into(),
            normal: Vec3::new(0.0, 0.0, 1.0),
            right: Vec3::new(1.0, 0.0, 0.0),
            down: Vec3::new(0.0, 1.0, 0.0),
        };
        assert_eq!(
            place_in_patient_space(&triangle(6.0), "1.9", Some(&plane), &candidates),
            Placement::Plane(plane.clone())
        );
        // Its base gone: as without it, its normal kept.
        let gone = MprPlaneRef {
            base_series_uid: "7".into(),
            ..plane
        };
        assert_eq!(
            place_in_patient_space(&triangle(6.0), "1.9", Some(&gone), &candidates),
            Placement::Slice {
                series_uid: "5".into(),
                slice: 3
            }
        );
        let tilted = MprPlaneRef {
            normal: Vec3::new(0.0, 1.0f64.to_radians().sin(), 1.0f64.to_radians().cos()),
            ..gone
        };
        assert!(matches!(
            place_in_patient_space(&triangle(6.0), "1.9", Some(&tilted), &candidates),
            Placement::Plane(p) if p.base_series_uid == "5"
        ));
    }

    #[test]
    fn report_notes_say_what_was_left_out() {
        set_lang(Lang::Fr);
        assert_eq!(report_note(&[], &[]), "");
        assert_eq!(
            report_note(
                &[
                    RecordError::NoFrameOfReference,
                    RecordError::NotOpen,
                    RecordError::NoFrameOfReference
                ],
                &[Withheld::PetNotShown, Withheld::PetNotShown]
            ),
            " (1 mesure(s) non incluse(s) : série non ouverte ; \
             2 mesure(s) non incluse(s) : série sans repère patient ; \
             statistiques TEP non incluses : TEP non affichée)"
        );
        set_lang(Lang::En);
        assert_eq!(
            report_note(&[], &[Withheld::DoseError]),
            " (dose error statistics not included: no DICOM concept describes them)"
        );
        assert_eq!(
            report_note(&[], &[Withheld::PlaneOnly]),
            " (statistics not included: MPR plane closed)"
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn mpr_plane_json_survives() {
        let p = mpr_plane_ref(
            "5",
            "Coronal",
            &ImagePlane {
                position: Vec3::default(),
                row_cosines: Vec3::new(1.0, 0.0, 0.0),
                col_cosines: Vec3::new(0.0, 0.0, -1.0),
                row_spacing: 2.0,
                col_spacing: 1.0,
                slice_thickness: None,
            },
        );
        let json: Value = serde_json::from_str(&p.to_json()).unwrap();
        assert_eq!(json["base"], "5");
        assert_eq!(MprPlaneRef::from_json(&p.to_json()), Some(p));
    }
}
