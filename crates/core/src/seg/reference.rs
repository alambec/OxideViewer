//! The series a SEG was drawn on. Its Referenced Series Sequence (0008,1115)
//! names it; some SEGs leave that out, and the per-frame Derivation Image
//! Sequence too, and only list their source images at the top level
//! (Referenced Image Sequence, Source Image Sequence — e.g. the I-SPY 1 SEGs
//! of the Imaging Data Commons). The series is then found among the study's
//! by these images, else by its geometry: same frame of reference, same
//! orientation and size, a slice under every frame.

use std::collections::HashSet;

use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;

use crate::geometry::{ImagePlane, Vec3};
use crate::seg::decode::{frame_plane, items, number, text};
use crate::stack::ImageStack;

/// The item of the Referenced Series Sequence that names the images the SEG
/// was drawn on: the first one whose instances are not all SEG instances.
/// A SEG that refines another names it in a further item (Common Instance
/// Reference); a reader never takes that one for the images' series. Falls
/// back on the first item.
pub(crate) fn images_series_item(obj: &InMemDicomObject) -> Option<&InMemDicomObject> {
    let list = items(obj, tags::REFERENCED_SERIES_SEQUENCE);
    let only_segs = |series: &InMemDicomObject| {
        let instances = items(series, tags::REFERENCED_INSTANCE_SEQUENCE);
        !instances.is_empty()
            && instances.iter().all(|i| {
                text(i, tags::REFERENCED_SOP_CLASS_UID).as_deref()
                    == Some(dicom_dictionary_std::uids::SEGMENTATION_STORAGE)
            })
    };
    list.iter().find(|s| !only_segs(s)).or_else(|| list.first())
}

/// What a SEG says about the images it was drawn on.
#[derive(Debug, Clone, PartialEq)]
pub struct SegReference {
    /// First series of the Referenced Series Sequence.
    pub series_uid: Option<String>,
    /// SOP Instance UIDs of the Referenced Image Sequence (top level and
    /// functional groups).
    pub referenced_images: Vec<String>,
    /// SOP Instance UIDs of the Source Image Sequence (top level and the
    /// frames' Derivation Image Sequence).
    pub source_images: Vec<String>,
    pub frame_of_reference_uid: Option<String>,
    pub rows: usize,
    pub cols: usize,
    /// Plane of each frame whose functional groups give one.
    pub planes: Vec<ImagePlane>,
}

/// How the source series of a SEG was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceMatch {
    /// Named by its Referenced Series Sequence.
    Referenced,
    /// The study's series holding the most of its listed source images.
    Images,
    /// A series of the study it lies on (frame of reference, slices).
    Geometry,
}

/// Positions closer than this along the normal are one slice (mm).
const SAME_POSITION: f64 = 0.01;

impl SegReference {
    pub(crate) fn read(obj: &InMemDicomObject) -> SegReference {
        let sop_uids = |list: &[InMemDicomObject]| -> Vec<String> {
            list.iter()
                .filter_map(|i| text(i, tags::REFERENCED_SOP_INSTANCE_UID))
                .filter(|u| !u.is_empty())
                .collect()
        };
        let shared = items(obj, tags::SHARED_FUNCTIONAL_GROUPS_SEQUENCE).first();
        let frames = items(obj, tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE);
        let groups = || std::iter::once(obj).chain(shared).chain(frames);
        let referenced_images = groups()
            .flat_map(|g| sop_uids(items(g, tags::REFERENCED_IMAGE_SEQUENCE)))
            .collect();
        let source_images = sop_uids(items(obj, tags::SOURCE_IMAGE_SEQUENCE))
            .into_iter()
            .chain(groups().flat_map(|g| {
                items(g, tags::DERIVATION_IMAGE_SEQUENCE)
                    .iter()
                    .flat_map(|d| sop_uids(items(d, tags::SOURCE_IMAGE_SEQUENCE)))
            }))
            .collect();
        SegReference {
            series_uid: images_series_item(obj)
                .and_then(|s| text(s, tags::SERIES_INSTANCE_UID))
                .filter(|u| !u.is_empty()),
            referenced_images,
            source_images,
            frame_of_reference_uid: text(obj, tags::FRAME_OF_REFERENCE_UID)
                .filter(|u| !u.is_empty()),
            rows: number(obj, tags::ROWS).unwrap_or(0) as usize,
            cols: number(obj, tags::COLUMNS).unwrap_or(0) as usize,
            planes: frames
                .iter()
                .filter_map(|f| frame_plane(f, shared))
                .collect(),
        }
    }

    /// The series of `candidates` (the study's image series: UID and stack,
    /// in study order) the SEG was drawn on: the one it names; else the one
    /// holding the most of its Referenced Image Sequence images, then of its
    /// Source Image Sequence ones; else one it lies on. A series with one
    /// slice per position is preferred at each step (a dynamic series
    /// repeats its positions, and a frame known by its position alone would
    /// land on the first phase), one that repeats them coming last.
    pub fn source_series(
        &self,
        candidates: &[(&str, &ImageStack)],
    ) -> Option<(String, SourceMatch)> {
        if let Some(uid) = &self.series_uid {
            return Some((uid.clone(), SourceMatch::Referenced));
        }
        let distinct: Vec<bool> = candidates
            .iter()
            .map(|(_, s)| distinct_positions(s))
            .collect();
        let mut repeating = None;
        for listed in [&self.referenced_images, &self.source_images] {
            let wanted: HashSet<&str> = listed.iter().map(String::as_str).collect();
            if wanted.is_empty() {
                continue;
            }
            let holding = |k: &usize| {
                candidates[*k]
                    .1
                    .instances
                    .iter()
                    .filter(|m| wanted.contains(m.sop_instance_uid.as_str()))
                    .count()
            };
            // The first of those holding the most (study order on a tie).
            let best = |one_per_position: bool| {
                (0..candidates.len())
                    .filter(|k| distinct[*k] == one_per_position)
                    .map(|k| (k, holding(&k)))
                    .filter(|(_, n)| *n > 0)
                    .fold(None, |best: Option<(usize, usize)>, c| match best {
                        Some(b) if b.1 >= c.1 => Some(b),
                        _ => Some(c),
                    })
            };
            if let Some((k, _)) = best(true) {
                return Some((candidates[k].0.to_owned(), SourceMatch::Images));
            }
            if repeating.is_none() {
                repeating = best(false).map(|(k, _)| (k, SourceMatch::Images));
            }
        }
        let fitting: Vec<usize> = (0..candidates.len())
            .filter(|&k| self.lies_on(candidates[k].1))
            .collect();
        fitting
            .iter()
            .find(|&&k| distinct[k])
            .map(|&k| (k, SourceMatch::Geometry))
            .or(repeating)
            .or_else(|| fitting.first().map(|&k| (k, SourceMatch::Geometry)))
            .map(|(k, how)| (candidates[k].0.to_owned(), how))
    }

    /// Whether every frame of the SEG lies on a slice of `stack`: same frame
    /// of reference, same size, same row and column axes (possibly
    /// reversed or swapped), a slice at each frame's position along the
    /// normal. The position must match within a tenth of the slice spacing,
    /// not half of it: any position between two slices of a coarser
    /// series is within half its spacing of one of them.
    pub fn lies_on(&self, stack: &ImageStack) -> bool {
        let Some(frame_of_reference) = &self.frame_of_reference_uid else {
            return false;
        };
        if self.planes.is_empty()
            || !stack
                .instances
                .iter()
                .any(|m| m.frame_of_reference_uid.as_ref() == Some(frame_of_reference))
        {
            return false;
        }
        let size = stack.instances.first().and_then(|m| m.pixel.as_ref());
        if size
            .is_none_or(|p| (usize::from(p.rows), usize::from(p.columns)) != (self.rows, self.cols))
        {
            return false;
        }
        let planes: Vec<ImagePlane> = (0..stack.len()).filter_map(|i| stack.plane(i)).collect();
        let Some(first) = planes.first() else {
            return false;
        };
        let normal = first.normal();
        let along_axis = |v: Vec3| {
            [first.row_cosines, first.col_cosines]
                .iter()
                .any(|a| a.dot(v).abs() > 1.0 - 1e-4)
        };
        let aligned = |p: &ImagePlane| along_axis(p.row_cosines) && along_axis(p.col_cosines);
        if !planes.iter().chain(&self.planes).all(aligned) {
            return false;
        }
        let along = sorted_positions(&planes, normal);
        let gap = along
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|g| *g > SAME_POSITION)
            .fold(f64::INFINITY, f64::min);
        let tolerance = if gap.is_finite() {
            gap / 10.0
        } else {
            first.slice_thickness.unwrap_or(0.0) / 10.0
        }
        .max(1e-3);
        self.planes.iter().all(|p| {
            let d = p.position.dot(normal);
            let k = along.partition_point(|a| *a < d);
            [k.checked_sub(1), Some(k)]
                .into_iter()
                .flatten()
                .filter_map(|k| along.get(k))
                .any(|a| (a - d).abs() <= tolerance)
        })
    }
}

/// Positions of `planes` along `normal`, sorted.
fn sorted_positions(planes: &[ImagePlane], normal: Vec3) -> Vec<f64> {
    let mut along: Vec<f64> = planes.iter().map(|p| p.position.dot(normal)).collect();
    along.sort_by(f64::total_cmp);
    along
}

/// Whether no two slices of `stack` share a position (one phase, one
/// acquisition). A stack without geometry counts as such.
fn distinct_positions(stack: &ImageStack) -> bool {
    let planes: Vec<ImagePlane> = (0..stack.len()).filter_map(|i| stack.plane(i)).collect();
    let Some(normal) = planes.first().map(ImagePlane::normal) else {
        return true;
    };
    sorted_positions(&planes, normal)
        .windows(2)
        .all(|w| w[1] - w[0] > SAME_POSITION)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::DicomJson;
    use crate::seg::decode::{decode_seg, seg_reference};
    use crate::seg::encode::tests::{open, stack};
    use crate::seg::encode::{SegExportOptions, encode_seg, item, sequence};
    use crate::seg::model::{Labelmap, Segment};
    use crate::study::InstanceMeta;
    use dicom_core::value::PrimitiveValue;
    use dicom_core::{DataElement, VR};
    use dicom_dictionary_std::uids;
    use dicom_object::FileDicomObject;
    use serde_json::json;

    /// Axial orientation of the encode tests' stack.
    const AXIAL: [f64; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

    /// A 4×4 MR series of the encode tests' geometry (1 mm pixels, top-left
    /// at (-2, -2)): one instance per z in `zs`, of orientation `iop`, in
    /// frame of reference `for_uid`.
    fn series(uid: &str, zs: &[f64], iop: [f64; 6], for_uid: &str) -> ImageStack {
        let instances = zs
            .iter()
            .enumerate()
            .map(|(k, z)| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1.2.3"]},
                        "0020000E": {"vr": "UI", "Value": [uid]},
                        "00080018": {"vr": "UI", "Value": [format!("{uid}.{k}")]},
                        "00080016": {"vr": "UI", "Value": [uids::MR_IMAGE_STORAGE]},
                        "00200052": {"vr": "UI", "Value": [for_uid]},
                        "00280010": {"vr": "US", "Value": [4]},
                        "00280011": {"vr": "US", "Value": [4]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [-2.0, -2.0, z]},
                        "00200037": {"vr": "DS", "Value": iop},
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

    fn uid_items(uids: &[String]) -> Vec<InMemDicomObject> {
        uids.iter()
            .map(|u| {
                item([DataElement::new(
                    tags::REFERENCED_SOP_INSTANCE_UID,
                    VR::UI,
                    PrimitiveValue::from(u.as_str()),
                )])
            })
            .collect()
    }

    fn part10(obj: &FileDicomObject<InMemDicomObject>) -> Vec<u8> {
        let mut bytes = Vec::new();
        obj.write_all(&mut bytes).unwrap();
        bytes
    }

    /// A BINARY SEG of 4 frames at z = 0, 2, 4, 6 in frame of reference
    /// 1.9, written as the I-SPY 1 SEGs are: no Referenced Series Sequence,
    /// no per-frame Derivation Image Sequence, its source images listed at
    /// the top level only.
    fn unreferenced_seg(referenced: &[String], sources: &[String]) -> (Vec<u8>, Labelmap) {
        let mut map = Labelmap::new(4, 4, 4);
        map.set(1, 1, 0, 1);
        map.set(2, 3, 2, 1);
        map.set(0, 0, 3, 1);
        let encoded = encode_seg(
            &map,
            &[Segment::new(1)],
            &stack(4),
            &SegExportOptions::default(),
        )
        .unwrap();
        let mut obj = open(&encoded.part10);
        obj.remove_element(tags::REFERENCED_SERIES_SEQUENCE);
        let frames: Vec<InMemDicomObject> = obj
            .element(tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()
            .iter()
            .map(|f| {
                let mut f = f.clone();
                f.remove_element(tags::DERIVATION_IMAGE_SEQUENCE);
                f
            })
            .collect();
        obj.put(sequence(tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE, frames));
        if !referenced.is_empty() {
            obj.put(sequence(
                tags::REFERENCED_IMAGE_SEQUENCE,
                uid_items(referenced),
            ));
        }
        if !sources.is_empty() {
            obj.put(sequence(tags::SOURCE_IMAGE_SEQUENCE, uid_items(sources)));
        }
        (part10(&obj), map)
    }

    fn uids_of(stack: &ImageStack) -> Vec<String> {
        stack
            .instances
            .iter()
            .map(|m| m.sop_instance_uid.clone())
            .collect()
    }

    #[test]
    fn a_seg_without_referenced_series_finds_its_series_in_the_study() {
        // As in the I-SPY 1 study: a dynamic series of 3 phases at the same
        // positions, two of its derived series (one slice per position), a
        // T2 of coarser slices over the same range, one of the same slices
        // rotated in plane, and a series of another frame of reference.
        let zs = [0.0, 2.0, 4.0, 6.0];
        let dynamic_zs: Vec<f64> = zs.iter().flat_map(|z| [*z; 3]).collect();
        let dynamic = series("1.5.1", &dynamic_zs, AXIAL, "1.9");
        let pe2 = series("1.5.2", &zs, AXIAL, "1.9");
        let ser = series("1.5.3", &zs, AXIAL, "1.9");
        // Every z of the SEG within half a spacing (1.75 mm) of a slice.
        let t2 = series("1.5.4", &[-1.0, 2.5, 6.0], AXIAL, "1.9");
        let (c, s) = (6f64.to_radians().cos(), 6f64.to_radians().sin());
        let rotated = series("1.5.6", &zs, [c, s, 0.0, -s, c, 0.0], "1.9");
        let other = series("1.5.5", &zs, AXIAL, "1.8");
        let study = [
            ("1.5.1", &dynamic),
            ("1.5.4", &t2),
            ("1.5.6", &rotated),
            ("1.5.5", &other),
            ("1.5.2", &pe2),
            ("1.5.3", &ser),
        ];
        let study: Vec<(&str, &ImageStack)> = study.iter().map(|(u, s)| (*u, *s)).collect();

        // Referenced images in SER, source images in the dynamic series: SER.
        let (bytes, map) = unreferenced_seg(&uids_of(&ser), &uids_of(&dynamic)[..8]);
        let reference = seg_reference(&bytes).unwrap();
        assert_eq!(reference.series_uid, None);
        assert_eq!(reference.referenced_images.len(), 4);
        assert_eq!(reference.source_images.len(), 8);
        assert_eq!(reference.planes.len(), 3, "one plane per stored frame");
        assert_eq!(
            reference.source_series(&study),
            Some(("1.5.3".to_owned(), SourceMatch::Images))
        );
        // Placed on that series by position, voxel for voxel.
        let (decoded, _) = decode_seg(&bytes, &ser).unwrap();
        assert_eq!(decoded, map);

        // Source images only, in the dynamic series that repeats its
        // positions: the first series with one slice per position it lies
        // on (PE2), not the T2, the rotated one nor the other frame of
        // reference.
        let (bytes, _) = unreferenced_seg(&[], &uids_of(&dynamic));
        let reference = seg_reference(&bytes).unwrap();
        assert!(!reference.lies_on(&t2));
        assert!(!reference.lies_on(&rotated));
        assert!(!reference.lies_on(&other));
        assert!(reference.lies_on(&dynamic));
        assert_eq!(
            reference.source_series(&study),
            Some(("1.5.2".to_owned(), SourceMatch::Geometry))
        );
        // Without PE2 and SER, the dynamic series it lists.
        let few = [study[0], study[1], study[2], study[3]];
        assert_eq!(
            reference.source_series(&few),
            Some(("1.5.1".to_owned(), SourceMatch::Images))
        );

        // Nothing listed: by geometry alone; nothing fitting: none.
        let (bytes, _) = unreferenced_seg(&[], &[]);
        let reference = seg_reference(&bytes).unwrap();
        assert_eq!(
            reference.source_series(&study),
            Some(("1.5.2".to_owned(), SourceMatch::Geometry))
        );
        assert_eq!(
            reference.source_series(&[study[1], study[2], study[3]]),
            None
        );

        // The metadata of the SEG says the same as its file.
        let json = crate::json::json_of_object(&open(&bytes));
        let seg = crate::seg::SegMetadata::from_json(&json).unwrap();
        assert_eq!(seg.reference(), reference);
    }

    #[test]
    fn a_referenced_series_is_taken_as_is() {
        let mut map = Labelmap::new(4, 4, 4);
        map.set(1, 1, 2, 1);
        let encoded = encode_seg(
            &map,
            &[Segment::new(1)],
            &stack(4),
            &SegExportOptions::default(),
        )
        .unwrap();
        let reference = seg_reference(&encoded.part10).unwrap();
        assert_eq!(reference.source_images, ["1.2.3.4.2"]);
        assert_eq!(
            reference.source_series(&[]),
            Some(("1.2.3.4".to_owned(), SourceMatch::Referenced))
        );
    }
}
