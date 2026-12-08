//! DICOM Segmentation decoder (BINARY and FRACTIONAL; multi-class, and
//! multi-label as layers of segments that do not overlap).

use std::collections::{BTreeMap, HashMap};

use dicom_core::Tag;
use dicom_dictionary_std::{tags, uids};
use dicom_object::{DefaultDicomObject, InMemDicomObject};
use serde::{Deserialize, Serialize};

use crate::geometry::{ImagePlane, Vec3};
use crate::image::codec;
use crate::json::DicomJson;
use crate::seg::color::dicom_lab_to_srgb;
use crate::seg::encode::SegError;
use crate::seg::model::{
    AlgorithmType, Code, FULL_FRACTION, FractionalType, HALF_FRACTION, Labelmap, SegLayer, Segment,
    SegmentationType, Tracking,
};
use crate::seg::reference::SegReference;
use crate::stack::ImageStack;
use crate::study::{Photometric, PixelModule};

fn parse(part10: &[u8]) -> Result<DefaultDicomObject, SegError> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_depth(body, crate::depth::MAX_SEQUENCE_DEPTH)
        .map_err(|e| SegError::Dicom(e.to_string()))?;
    dicom_object::from_reader(body).map_err(|e| SegError::Dicom(e.to_string()))
}

pub(crate) fn text(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let value = obj.element(tag).ok()?.to_str().ok()?;
    Some(value.trim_end_matches(['\0', ' ']).to_string())
}

pub(crate) fn number(obj: &InMemDicomObject, tag: Tag) -> Option<u32> {
    obj.element(tag).ok()?.to_int::<u32>().ok()
}

pub(crate) fn items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
    obj.element(tag).ok().and_then(|e| e.items()).unwrap_or(&[])
}

fn code_of(c: &InMemDicomObject) -> Code {
    Code {
        value: text(c, tags::CODE_VALUE).unwrap_or_default(),
        scheme: text(c, tags::CODING_SCHEME_DESIGNATOR).unwrap_or_default(),
        meaning: text(c, tags::CODE_MEANING).unwrap_or_default(),
    }
}

fn code(obj: &InMemDicomObject, tag: Tag) -> Code {
    items(obj, tag)
        .first()
        .map(code_of)
        .unwrap_or_else(Code::tissue)
}

/// Every coded item of a sequence that holds a code value.
fn codes(obj: &InMemDicomObject, tag: Tag) -> Vec<Code> {
    items(obj, tag)
        .iter()
        .map(code_of)
        .filter(|c| !c.value.is_empty())
        .collect()
}

/// A segment from its Segment Sequence item; `ignored_uids` counts a Tracking
/// UID that is not a valid UID, which is left out.
fn segment(item: &InMemDicomObject, ignored_uids: &mut usize) -> Option<Segment> {
    let number = u8::try_from(number(item, tags::SEGMENT_NUMBER)?).ok()?;
    let mut segment = Segment::new(number);
    if let Some(label) = text(item, tags::SEGMENT_LABEL).filter(|l| !l.is_empty()) {
        segment.label = label;
    }
    segment.algorithm =
        AlgorithmType::parse(&text(item, tags::SEGMENT_ALGORITHM_TYPE).unwrap_or_default());
    segment.category = code(item, tags::SEGMENTED_PROPERTY_CATEGORY_CODE_SEQUENCE);
    segment.kind = code(item, tags::SEGMENTED_PROPERTY_TYPE_CODE_SEQUENCE);
    if let Some(kind) = items(item, tags::SEGMENTED_PROPERTY_TYPE_CODE_SEQUENCE).first() {
        segment.type_modifiers = codes(kind, tags::SEGMENTED_PROPERTY_TYPE_MODIFIER_CODE_SEQUENCE);
    }
    if let Some(region) = items(item, tags::ANATOMIC_REGION_SEQUENCE).first() {
        let region_code = code_of(region);
        if !region_code.value.is_empty() {
            segment.anatomic_region = Some(region_code);
            segment.anatomic_region_modifiers =
                codes(region, tags::ANATOMIC_REGION_MODIFIER_SEQUENCE);
        }
    }
    segment.algorithm_name = text(item, tags::SEGMENT_ALGORITHM_NAME)
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());
    let id = text(item, tags::TRACKING_ID)
        .map(|i| i.trim().to_string())
        .unwrap_or_default();
    let uid = text(item, tags::TRACKING_UID)
        .map(|u| u.trim().to_string())
        .unwrap_or_default();
    let uid = if uid.is_empty() || crate::uid::is_valid_uid(&uid) {
        uid
    } else {
        *ignored_uids += 1;
        String::new()
    };
    if !id.is_empty() || !uid.is_empty() {
        segment.tracking = Some(Tracking { id, uid });
    }
    let lab = item
        .element(tags::RECOMMENDED_DISPLAY_CIE_LAB_VALUE)
        .ok()
        .and_then(|e| e.to_multi_int::<u16>().ok());
    if let Some([l, a, b]) = lab.as_deref() {
        segment.color = dicom_lab_to_srgb([*l, *a, *b]);
    }
    Some(segment)
}

/// Series the segmentation was drawn on (Referenced Series Sequence). Read
/// without the Pixel Data (megabytes for a large SEG).
pub fn referenced_series_uid(part10: &[u8]) -> Option<String> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_header(body, crate::depth::MAX_SEQUENCE_DEPTH).ok()?;
    let obj = dicom_object::OpenFileOptions::new()
        .read_until(tags::PIXEL_DATA)
        .from_reader(body)
        .ok()?;
    referenced_series(&obj)
}

fn referenced_series(obj: &InMemDicomObject) -> Option<String> {
    crate::seg::reference::images_series_item(obj).and_then(|s| text(s, tags::SERIES_INSTANCE_UID))
}

/// What the SEG says about the images it was drawn on, to find its series
/// when it does not name it ([`SegReference::source_series`]). Read without
/// the Pixel Data; `None` for a file that does not read.
pub fn seg_reference(part10: &[u8]) -> Option<SegReference> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_header(body, crate::depth::MAX_SEQUENCE_DEPTH).ok()?;
    let obj = dicom_object::OpenFileOptions::new()
        .read_until(tags::PIXEL_DATA)
        .from_reader(body)
        .ok()?;
    Some(SegReference::read(&obj))
}

/// What a SEG is decoded onto: the slices of a stack, with their source
/// image and plane — all the decoder needs of the stack, small enough to be
/// sent to a worker with the SEG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SegGrid {
    pub cols: usize,
    pub rows: usize,
    /// Source image of each slice: SOP Instance UID and 1-based frame.
    pub sources: Vec<(String, u32)>,
    /// Instances with several frames: their UID alone is not enough.
    pub multiframe: Vec<String>,
    /// Plane of each slice, when known.
    pub planes: Vec<Option<ImagePlane>>,
}

impl SegGrid {
    /// The grid of `stack`; an error for a stack without image.
    pub fn of(stack: &ImageStack) -> Result<SegGrid, SegError> {
        let pixel = stack
            .instances
            .first()
            .and_then(|m| m.pixel.as_ref())
            .ok_or_else(|| SegError::Unsupported("pile sans image".into()))?;
        Ok(SegGrid {
            cols: usize::from(pixel.columns),
            rows: usize::from(pixel.rows),
            sources: stack
                .frames
                .iter()
                .map(|f| {
                    (
                        stack.instances[f.instance].sop_instance_uid.clone(),
                        f.frame,
                    )
                })
                .collect(),
            multiframe: stack
                .instances
                .iter()
                .filter(|m| m.pixel.as_ref().is_some_and(|p| p.number_of_frames > 1))
                .map(|m| m.sop_instance_uid.clone())
                .collect(),
            planes: (0..stack.len()).map(|k| stack.plane(k)).collect(),
        })
    }

    /// Number of slices.
    pub fn len(&self) -> usize {
        self.sources.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }
}

/// Finds the slice of a grid a SEG frame belongs to: by the SOP Instance
/// UID of its source image, else by its position along the slice normal.
struct SliceLocator<'a> {
    /// Slice of each (source instance, 1-based frame).
    by_uid: HashMap<(&'a str, u32), usize>,
    /// Instances with several frames: their UID alone is not enough.
    multiframe: std::collections::HashSet<&'a str>,
    positions: Vec<Option<Vec3>>,
    normal: Option<Vec3>,
    tolerance: f64,
}

impl<'a> SliceLocator<'a> {
    fn new(grid: &'a SegGrid) -> SliceLocator<'a> {
        let by_uid = grid
            .sources
            .iter()
            .enumerate()
            .map(|(k, (uid, frame))| ((uid.as_str(), *frame), k))
            .collect();
        let multiframe = grid.multiframe.iter().map(String::as_str).collect();
        let positions = grid.planes.iter().map(|p| p.map(|p| p.position)).collect();
        let normal = grid.planes.iter().flatten().next().map(|p| p.normal());
        let spacing = match grid.planes.as_slice() {
            [Some(a), Some(b), ..] => (b.position - a.position).norm(),
            _ => 1.0,
        };
        SliceLocator {
            by_uid,
            multiframe,
            positions,
            normal,
            tolerance: (spacing / 2.0).max(1e-3),
        }
    }

    fn locate(&self, frame: &InMemDicomObject) -> Option<usize> {
        let source = items(frame, tags::DERIVATION_IMAGE_SEQUENCE)
            .iter()
            .flat_map(|d| items(d, tags::SOURCE_IMAGE_SEQUENCE))
            .find_map(|s| {
                let uid = text(s, tags::REFERENCED_SOP_INSTANCE_UID)?;
                Some((uid, number(s, tags::REFERENCED_FRAME_NUMBER)))
            });
        if let Some((uid, frame_number)) = &source {
            // A multi-frame source is only identified with its frame number.
            let frame_number = match frame_number {
                Some(n) => Some(*n),
                None if self.multiframe.contains(uid.as_str()) => None,
                None => Some(1),
            };
            if let Some(&k) = frame_number.and_then(|n| self.by_uid.get(&(uid.as_str(), n))) {
                return Some(k);
            }
        }
        let position = items(frame, tags::PLANE_POSITION_SEQUENCE)
            .first()?
            .element(tags::IMAGE_POSITION_PATIENT)
            .ok()?
            .to_multi_float64()
            .ok()
            .and_then(|v| Vec3::from_slice(&v))?;
        let normal = self.normal?;
        self.positions
            .iter()
            .enumerate()
            .filter_map(|(k, p)| p.map(|p| (k, (p - position).dot(normal).abs())))
            .filter(|(_, d)| *d <= self.tolerance)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| k)
    }
}

/// First item of `tag` in a per-frame functional group, else in the shared
/// one.
fn functional_group<'a>(
    frame: &'a InMemDicomObject,
    shared: Option<&'a InMemDicomObject>,
    tag: Tag,
) -> Option<&'a InMemDicomObject> {
    items(frame, tag)
        .first()
        .or_else(|| shared.and_then(|s| items(s, tag).first()))
}

fn floats(obj: &InMemDicomObject, tag: Tag) -> Option<Vec<f64>> {
    obj.element(tag).ok()?.to_multi_float64().ok()
}

/// Plane of a SEG frame from its functional groups (Plane Orientation, Plane
/// Position, Pixel Measures), `None` when one is missing.
pub(crate) fn frame_plane(
    frame: &InMemDicomObject,
    shared: Option<&InMemDicomObject>,
) -> Option<ImagePlane> {
    let orientation = floats(
        functional_group(frame, shared, tags::PLANE_ORIENTATION_SEQUENCE)?,
        tags::IMAGE_ORIENTATION_PATIENT,
    )?;
    let position = floats(
        functional_group(frame, shared, tags::PLANE_POSITION_SEQUENCE)?,
        tags::IMAGE_POSITION_PATIENT,
    )?;
    let spacing = floats(
        functional_group(frame, shared, tags::PIXEL_MEASURES_SEQUENCE)?,
        tags::PIXEL_SPACING,
    )?;
    let ([row_spacing, col_spacing, ..], Some(rest)) = (spacing.as_slice(), orientation.get(3..))
    else {
        return None;
    };
    if *row_spacing <= 0.0 || *col_spacing <= 0.0 {
        return None;
    }
    Some(ImagePlane {
        position: Vec3::from_slice(&position)?,
        row_cosines: Vec3::from_slice(&orientation)?.normalized(),
        col_cosines: Vec3::from_slice(rest)?.normalized(),
        row_spacing: *row_spacing,
        col_spacing: *col_spacing,
        slice_thickness: None,
    })
}

/// Where the pixels of a slice are in a SEG frame stored on another grid
/// (rows or columns reversed, transposed, shifted): frame column
/// `m[0]·c + m[1]·r + m[2]` and row `m[3]·c + m[4]·r + m[5]` for the slice
/// pixel at column `c`, row `r`, nearest pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
struct FrameMap {
    m: [f64; 6],
}

impl FrameMap {
    /// The map from `slice` to `frame`, `None` when both share one grid.
    fn between(slice: &ImagePlane, frame: &ImagePlane) -> Option<FrameMap> {
        let offset = slice.position - frame.position;
        let (u, v) = (frame.row_cosines, frame.col_cosines);
        let m = [
            slice.row_cosines.dot(u) * slice.col_spacing / frame.col_spacing,
            slice.col_cosines.dot(u) * slice.row_spacing / frame.col_spacing,
            offset.dot(u) / frame.col_spacing,
            slice.row_cosines.dot(v) * slice.col_spacing / frame.row_spacing,
            slice.col_cosines.dot(v) * slice.row_spacing / frame.row_spacing,
            offset.dot(v) / frame.row_spacing,
        ];
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let same = m.iter().zip(identity).all(|(a, b)| (a - b).abs() < 1e-3);
        (!same).then_some(FrameMap { m })
    }

    /// Frame pixel of each slice pixel of row `r` (`cols` pixels), `None`
    /// outside the frame (`cols` × `rows`), as [`FrameMap::source`] gives
    /// them, written to `out`. A map of whole numbers (rows or columns
    /// reversed, transposed, shifted by whole pixels: the usual case) is
    /// stepped in integers; any other rounds each position (`floor(x + ½)`,
    /// a single instruction where `round` is a library call, as in wasm).
    fn row_sources(&self, r: usize, cols: usize, rows: usize, out: &mut [Option<usize>]) {
        let m = &self.m;
        let (w, h) = (cols as i64, rows as i64);
        let place = |fc: i64, fr: i64| {
            ((0..w).contains(&fc) && (0..h).contains(&fr)).then(|| (fr * w + fc) as usize)
        };
        let whole = m.iter().all(|v| (v - v.round()).abs() < 1e-6);
        if whole {
            let [a, b, c, d, e, f] = m.map(|v| v.round() as i64);
            let (c0, r0) = (b * r as i64 + c, e * r as i64 + f);
            for (x, q) in out.iter_mut().enumerate() {
                let x = x as i64;
                *q = place(a * x + c0, d * x + r0);
            }
        } else {
            let r = r as f64;
            let (c0, r0) = (m[1] * r + m[2], m[4] * r + m[5]);
            for (x, q) in out.iter_mut().enumerate() {
                let x = x as f64;
                let fc = (m[0] * x + c0 + 0.5).floor();
                let fr = (m[3] * x + r0 + 0.5).floor();
                // Far outside: no overflow in the conversion.
                *q = if fc.abs() < 1e15 && fr.abs() < 1e15 {
                    place(fc as i64, fr as i64)
                } else {
                    None
                };
            }
        }
    }

    /// The slice pixel each frame pixel goes to, when the map is a
    /// one-to-one map of whole pixels (determinant ±1: rows or columns
    /// reversed, transposed, shifted by whole pixels) — the same placement
    /// as [`FrameMap::source`], read the other way, so that only the pixels
    /// set in a frame need moving. `None` for any other map.
    fn inverse(&self) -> Option<WholeMap> {
        let m = &self.m;
        if !m.iter().all(|v| (v - v.round()).abs() < 1e-6) {
            return None;
        }
        let [a, b, c, d, e, f] = m.map(|v| v.round() as i64);
        let det = a * e - b * d;
        if det.abs() != 1 {
            return None;
        }
        // (fc, fr) = A (x, y) + (c, f), so (x, y) = A⁻¹ ((fc, fr) − (c, f)),
        // A⁻¹ = [e, −b; −d, a] / det.
        Some(WholeMap {
            m: [e * det, -b * det, -d * det, a * det],
            offset: (c, f),
        })
    }

    /// Index in the frame (`cols` × `rows`) of slice pixel `p`, if inside.
    #[cfg(test)]
    fn source(&self, p: usize, cols: usize, rows: usize) -> Option<usize> {
        let (c, r) = ((p % cols) as f64, (p / cols) as f64);
        let m = &self.m;
        let fc = (m[0] * c + m[1] * r + m[2]).round();
        let fr = (m[3] * c + m[4] * r + m[5]).round();
        let inside = (0.0..cols as f64).contains(&fc) && (0.0..rows as f64).contains(&fr);
        inside.then(|| fr as usize * cols + fc as usize)
    }
}

/// Inverse of a one-to-one [`FrameMap`] of whole pixels: slice column
/// `m[0]·(c − c₀) + m[1]·(r − r₀)` and row `m[2]·(c − c₀) + m[3]·(r − r₀)` for
/// frame pixel (`c`, `r`), `offset` = (`c₀`, `r₀`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct WholeMap {
    m: [i64; 4],
    offset: (i64, i64),
}

impl WholeMap {
    /// Slice pixel of frame pixel `q` (`cols` × `rows`, the same grid
    /// size), if inside.
    fn target(&self, q: usize, cols: usize, rows: usize) -> Option<usize> {
        let (w, h) = (cols as i64, rows as i64);
        let (c, r) = (q as i64 % w - self.offset.0, q as i64 / w - self.offset.1);
        let x = self.m[0] * c + self.m[1] * r;
        let y = self.m[2] * c + self.m[3] * r;
        ((0..w).contains(&x) && (0..h).contains(&y)).then(|| (y * w + x) as usize)
    }
}

/// Pixel data of a SEG: the whole Pixel Data of a Part 10 file, or one
/// buffer per frame as WADO-RS frame retrieval gives them (each frame then
/// starts on a byte, even for 1-bit frames).
enum SegPixels<'a> {
    Contiguous(&'a [u8]),
    Frames(&'a [Vec<u8>]),
}

impl SegPixels<'_> {
    /// Bytes holding frame `f` (`per_frame` pixels) and the bit (or byte)
    /// offset of its first pixel in them; `None` when the frame is missing.
    fn frame(&self, f: usize, per_frame: usize, bytes: bool) -> Option<(&[u8], usize)> {
        match self {
            SegPixels::Contiguous(data) if bytes => {
                Some((data.get(f * per_frame..(f + 1) * per_frame)?, 0))
            }
            SegPixels::Contiguous(data) => {
                let (first, end) = (f * per_frame, (f + 1) * per_frame);
                let bytes = data.get(first / 8..end.div_ceil(8).min(data.len()))?;
                Some((bytes, first % 8))
            }
            SegPixels::Frames(frames) => Some((frames.get(f)?.as_slice(), 0)),
        }
    }

    /// The pixels of frame `f` in its segment (a set bit, or a byte of at
    /// least `threshold`), as slice pixels (`cols` × `rows`) with the
    /// frame's value there, `map` placing frame pixels stored on another
    /// grid. Only the set pixels are visited when the frame is on the
    /// slice's grid or `map` is one-to-one: a SEG of many segments is mostly
    /// zeros. Empty when the frame holds nothing or is missing.
    fn set_pixels(
        &self,
        f: usize,
        map: Option<&FrameMap>,
        cols: usize,
        rows: usize,
        bytes: bool,
        threshold: u32,
    ) -> Vec<(u32, u8)> {
        let per_frame = cols * rows;
        let push: Option<Option<WholeMap>> = match map {
            None => Some(None),
            Some(map) => map.inverse().map(Some),
        };
        let Some(push) = push else {
            // Any other map: every slice pixel looks up its frame pixel.
            let Some(values) = self.on_slice(f, map, cols, rows, bytes) else {
                return Vec::new();
            };
            return values
                .iter()
                .enumerate()
                .filter(|&(_, &v)| {
                    if bytes {
                        u32::from(v) >= threshold
                    } else {
                        v == 1
                    }
                })
                .map(|(p, &v)| (p as u32, v))
                .collect();
        };
        let Some((data, offset)) = self.frame(f, per_frame, bytes) else {
            return Vec::new();
        };
        let target = |q: usize| match push {
            None => Some(q),
            Some(inverse) => inverse.target(q, cols, rows),
        };
        let mut out = Vec::new();
        if bytes {
            for (q, &v) in data.iter().enumerate().take(per_frame) {
                if u32::from(v) >= threshold
                    && let Some(p) = target(q)
                {
                    out.push((p as u32, v));
                }
            }
        } else {
            for (i, &byte) in data.iter().enumerate() {
                if byte == 0 {
                    continue;
                }
                for bit in 0..8 {
                    if byte >> bit & 1 == 0 {
                        continue;
                    }
                    // Bit `i·8 + bit` of the bytes is frame pixel `q`.
                    let Some(q) = (i * 8 + bit).checked_sub(offset).filter(|&q| q < per_frame)
                    else {
                        continue;
                    };
                    if let Some(p) = target(q) {
                        out.push((p as u32, 1));
                    }
                }
            }
        }
        out
    }

    /// Values of frame `f` on the grid of its slice (`cols` × `rows`), one
    /// byte per slice pixel: its bit (0 or 1) or its byte, 0 outside the
    /// frame; `map` places frame pixels stored on another grid. `None` when
    /// the frame holds nothing (all its bytes zero) or is missing: a SEG of
    /// many segments is mostly empty frames, skipped without unpacking.
    fn on_slice(
        &self,
        f: usize,
        map: Option<&FrameMap>,
        cols: usize,
        rows: usize,
        bytes: bool,
    ) -> Option<Vec<u8>> {
        let per_frame = cols * rows;
        let (data, offset) = self.frame(f, per_frame, bytes)?;
        if data.iter().all(|&b| b == 0) {
            return None;
        }
        // Frame pixel `i`, 0 past the data.
        let value = |i: usize| -> u8 {
            if bytes {
                data.get(i).copied().unwrap_or(0)
            } else {
                let i = i + offset;
                data.get(i / 8).map_or(0, |&byte| byte >> (i % 8) & 1)
            }
        };
        let mut out = vec![0u8; per_frame];
        match map {
            None if bytes => {
                let n = data.len().min(per_frame);
                out[..n].copy_from_slice(&data[..n]);
            }
            None => {
                for (p, v) in out.iter_mut().enumerate() {
                    *v = value(p);
                }
            }
            Some(map) => {
                let mut sources = vec![None; cols];
                for (r, row) in out.chunks_exact_mut(cols).enumerate() {
                    map.row_sources(r, cols, rows, &mut sources);
                    for (v, q) in row.iter_mut().zip(&sources) {
                        *v = q.map_or(0, value);
                    }
                }
            }
        }
        Some(out)
    }
}

/// A decoded SEG: its segments in layers of segments that never overlap
/// (one layer for a multi-class SEG, several when segments overlap: a
/// multi-label SEG), and how it stored them.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedSeg {
    /// At least one layer; the first lists the segments without any pixel.
    pub layers: Vec<SegLayer>,
    pub segmentation_type: SegmentationType,
    /// Segments left out: numbered above 255, which a labelmap cannot hold.
    pub skipped_segments: usize,
    /// Segments whose Tracking UID is not a valid UID: it is dropped.
    pub ignored_tracking_uids: usize,
}

impl DecodedSeg {
    /// All the layers in one labelmap, a later layer over an earlier one
    /// where segments overlap, with all the segments. A fractional pixel is
    /// in its segment from half its fraction ([`HALF_FRACTION`]).
    pub fn flatten(self) -> (Labelmap, Vec<Segment>) {
        let mut layers = self.layers.into_iter().map(|mut layer| {
            if let Some(fractions) = &layer.fractions {
                for k in 0..layer.map.slices {
                    if layer.map.slice_labelled(k) == 0 {
                        continue;
                    }
                    let low: Vec<usize> = fractions
                        .slice(k)
                        .iter()
                        .enumerate()
                        .filter(|&(_, &f)| f != 0 && f < HALF_FRACTION)
                        .map(|(p, _)| p)
                        .collect();
                    if !low.is_empty() {
                        let slice = layer.map.slice_mut(k);
                        for p in low {
                            slice[p] = 0;
                        }
                    }
                }
            }
            layer
        });
        let Some(first) = layers.next() else {
            return (Labelmap::new(0, 0, 0), Vec::new());
        };
        let (mut map, mut segments) = (first.map, first.segments);
        for layer in layers {
            for k in 0..map.slices {
                if layer.map.slice_labelled(k) == 0 {
                    continue;
                }
                let target = map.slice_mut(k);
                for (t, &v) in target.iter_mut().zip(layer.map.slice(k)) {
                    if v != 0 {
                        *t = v;
                    }
                }
            }
            segments.extend(layer.segments);
        }
        segments.sort_by_key(|s| s.number);
        (map, segments)
    }
}

/// Decodes a SEG drawn on `stack` into a labelmap aligned with it, segments
/// that overlap in one labelmap (the later over the earlier: see
/// [`decode_seg_layers`] to keep them all). FRACTIONAL frames are
/// thresholded at half the Maximum Fractional Value ([`DecodedSeg::flatten`]);
/// frames that match no slice are ignored.
pub fn decode_seg(part10: &[u8], stack: &ImageStack) -> Result<(Labelmap, Vec<Segment>), SegError> {
    decode_seg_layers(part10, stack).map(DecodedSeg::flatten)
}

/// Decodes a SEG drawn on `stack` into layers aligned with it: segments are
/// put in the first layer where they overlap no other, so a multi-class SEG
/// gives one layer and a multi-label one several. A FRACTIONAL pixel of
/// non-zero value is labelled, its fraction kept in the layer's `fractions`
/// (a probability map is shown whole: where it counts as « in » is a display
/// choice, half for [`DecodedSeg::flatten`]); segments whose non-zero pixels
/// meet go to different layers. Frames that match no slice are ignored.
pub fn decode_seg_layers(part10: &[u8], stack: &ImageStack) -> Result<DecodedSeg, SegError> {
    decode_seg_layers_on(part10, &SegGrid::of(stack)?, &mut |_, _| {})
}

/// [`decode_seg_layers`] onto a [`SegGrid`] (e.g. in a worker), calling
/// `progress(done, total)` as its frames are read: `total` frames to place.
pub fn decode_seg_layers_on(
    part10: &[u8],
    grid: &SegGrid,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<DecodedSeg, SegError> {
    let obj = parse(part10)?;
    check_sop_class(&obj)?;
    if let Some(frames) = encapsulated_frames(&obj)? {
        return decode_object(&obj, &SegPixels::Frames(&frames), grid, progress);
    }
    let pixels = obj
        .element(tags::PIXEL_DATA)
        .map_err(|e| SegError::Dicom(e.to_string()))?
        .to_bytes()
        .map_err(|e| SegError::Dicom(e.to_string()))?;
    decode_object(&obj, &SegPixels::Contiguous(&pixels), grid, progress)
}

/// The frames of an encapsulated Pixel Data (RLE, JPEG, JPEG 2000…),
/// decoded to what native data holds for each frame: a byte per pixel, or
/// with 1 bit allocated the packed bits of the frame from its first byte;
/// `None` for native Pixel Data.
fn encapsulated_frames(obj: &DefaultDicomObject) -> Result<Option<Vec<Vec<u8>>>, SegError> {
    let dicom = |e: &dyn std::fmt::Display| SegError::Dicom(e.to_string());
    let element = obj.element(tags::PIXEL_DATA).map_err(|e| dicom(&e))?;
    let Some(fragments) = element.value().fragments() else {
        return Ok(None);
    };
    let uid = obj.meta().transfer_syntax().trim_end_matches(['\0', ' ']);
    let frames = number(obj, tags::NUMBER_OF_FRAMES).unwrap_or(1) as usize;
    let mut offsets: Vec<u64> = element
        .value()
        .offset_table()
        .unwrap_or(&[])
        .iter()
        .map(|&o| u64::from(o))
        .collect();
    if offsets.is_empty()
        && let Ok(extended) = obj.element(tags::EXTENDED_OFFSET_TABLE)
    {
        offsets = extended.to_multi_int::<u64>().map_err(|e| dicom(&e))?;
    }
    let encoded = frame_fragments(fragments, &offsets, frames)?;
    let bits = number(obj, tags::BITS_ALLOCATED).unwrap_or(1);
    if !matches!(bits, 1 | 8) {
        return Err(SegError::Unsupported(format!("{bits} bits alloués")));
    }
    let (rows, columns) = (
        number(obj, tags::ROWS).unwrap_or(0),
        number(obj, tags::COLUMNS).unwrap_or(0),
    );
    let pm = PixelModule {
        rows: u16::try_from(rows).unwrap_or(0),
        columns: u16::try_from(columns).unwrap_or(0),
        samples_per_pixel: 1,
        photometric: Photometric::Monochrome2,
        bits_allocated: bits as u16,
        bits_stored: bits as u16,
        high_bit: bits as u16 - 1,
        signed: false,
        planar_configuration: 0,
        number_of_frames: 1,
    };
    let per_frame = rows as usize * columns as usize;
    encoded
        .iter()
        .map(|frame| {
            let native = codec::decode_to_native(frame, uid, &pm).map_err(|e| dicom(&e))?;
            Ok(if bits == 1 && native.len() >= per_frame {
                pack_bits(&native[..per_frame])
            } else {
                native
            })
        })
        .collect::<Result<_, _>>()
        .map(Some)
}

/// The encoded bytes of each of `frames` frames: one fragment each, the
/// fragments an offset table (from the first byte of the first fragment's
/// item, PS3.5 A.4) puts in each, or every fragment for a single frame.
fn frame_fragments(
    fragments: &[Vec<u8>],
    offsets: &[u64],
    frames: usize,
) -> Result<Vec<Vec<u8>>, SegError> {
    if fragments.len() == frames {
        return Ok(fragments.to_vec());
    }
    if frames == 1 {
        return Ok(vec![fragments.concat()]);
    }
    if offsets.len() != frames {
        return Err(SegError::Dicom(format!(
            "{} fragment(s) pour {frames} frame(s), sans table des décalages",
            fragments.len()
        )));
    }
    let mut out = vec![Vec::new(); frames];
    // Position of each fragment's item: its 8-byte header, then its bytes.
    let mut position = 0u64;
    for fragment in fragments {
        let frame = offsets.partition_point(|&o| o <= position);
        let Some(frame) = frame.checked_sub(1) else {
            return Err(SegError::Dicom("table des décalages invalide".into()));
        };
        out[frame].extend_from_slice(fragment);
        position += 8 + fragment.len() as u64;
    }
    Ok(out)
}

/// One byte per pixel (non-zero: set) to bits, the first pixel in the
/// least significant bit, as 1-bit native Pixel Data.
fn pack_bits(pixels: &[u8]) -> Vec<u8> {
    let mut packed = vec![0u8; pixels.len().div_ceil(8)];
    for (i, _) in pixels.iter().enumerate().filter(|&(_, &v)| v != 0) {
        packed[i / 8] |= 1 << (i % 8);
    }
    packed
}

/// A SEG known by its WADO-RS metadata only, for servers that refuse its
/// Part 10 file (e.g. too large) but serve its frames.
#[derive(Debug, Clone)]
pub struct SegMetadata {
    obj: InMemDicomObject,
    frames: u32,
    /// The metadata it was read from (sent to a worker as is).
    json: DicomJson,
}

impl SegMetadata {
    /// Reads the metadata of a SEG instance: it must describe every frame
    /// (per-frame functional groups), which some servers leave out of large
    /// instances (`SegError::UndescribedFrames`).
    pub fn from_json(metadata: &DicomJson) -> Result<SegMetadata, SegError> {
        let obj = metadata.to_object();
        check_sop_class(&obj)?;
        let frames = number(&obj, tags::NUMBER_OF_FRAMES).unwrap_or(1);
        let described =
            u32::try_from(items(&obj, tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE).len())
                .unwrap_or(u32::MAX);
        if described < frames {
            return Err(SegError::UndescribedFrames { frames, described });
        }
        Ok(SegMetadata {
            obj,
            frames,
            json: metadata.clone(),
        })
    }

    /// The metadata it was read from.
    pub fn json(&self) -> &DicomJson {
        &self.json
    }

    /// Number of frames to retrieve (1-based numbers `1..=frame_count`).
    pub fn frame_count(&self) -> u32 {
        self.frames
    }

    /// Series the segmentation was drawn on (Referenced Series Sequence).
    pub fn referenced_series_uid(&self) -> Option<String> {
        referenced_series(&self.obj)
    }

    /// What the SEG says about the images it was drawn on.
    pub fn reference(&self) -> SegReference {
        SegReference::read(&self.obj)
    }

    /// Decodes the SEG from its frames, in order, in Explicit VR Little
    /// Endian, as `decode_seg` does from the Part 10 file.
    pub fn decode(
        &self,
        frames: &[Vec<u8>],
        stack: &ImageStack,
    ) -> Result<(Labelmap, Vec<Segment>), SegError> {
        self.decode_layers(frames, stack).map(DecodedSeg::flatten)
    }

    /// Decodes the SEG from its frames into layers, as `decode_seg_layers`
    /// does from the Part 10 file.
    pub fn decode_layers(
        &self,
        frames: &[Vec<u8>],
        stack: &ImageStack,
    ) -> Result<DecodedSeg, SegError> {
        self.decode_layers_on(frames, &SegGrid::of(stack)?, &mut |_, _| {})
    }

    /// [`SegMetadata::decode_layers`] onto a [`SegGrid`], calling
    /// `progress(done, total)` as its frames are read.
    pub fn decode_layers_on(
        &self,
        frames: &[Vec<u8>],
        grid: &SegGrid,
        progress: &mut dyn FnMut(usize, usize),
    ) -> Result<DecodedSeg, SegError> {
        if frames.len() != self.frames as usize {
            return Err(SegError::Dicom(format!(
                "{} frame(s) reçue(s) sur {}",
                frames.len(),
                self.frames
            )));
        }
        decode_object(&self.obj, &SegPixels::Frames(frames), grid, progress)
    }
}

fn check_sop_class(obj: &InMemDicomObject) -> Result<(), SegError> {
    if text(obj, tags::SOP_CLASS_UID).as_deref() != Some(uids::SEGMENTATION_STORAGE) {
        return Err(SegError::Unsupported(
            "ce n'est pas une segmentation DICOM".into(),
        ));
    }
    Ok(())
}

fn decode_object(
    obj: &InMemDicomObject,
    pixels: &SegPixels,
    grid: &SegGrid,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<DecodedSeg, SegError> {
    let (rows, cols) = (
        number(obj, tags::ROWS).unwrap_or(0) as usize,
        number(obj, tags::COLUMNS).unwrap_or(0) as usize,
    );
    if (rows, cols) != (grid.rows, grid.cols) {
        return Err(SegError::Unsupported(
            "dimensions différentes de la série source".into(),
        ));
    }
    let fractional = text(obj, tags::SEGMENTATION_TYPE).as_deref() == Some("FRACTIONAL");
    let bytes = fractional || number(obj, tags::BITS_ALLOCATED).unwrap_or(1) == 8;
    let max = number(obj, tags::MAXIMUM_FRACTIONAL_VALUE)
        .filter(|&m| m > 0)
        .unwrap_or(255)
        .min(255);
    // Every non-zero fraction is kept; a byte of a BINARY frame is set from
    // half its range.
    let threshold = if fractional { 1 } else { max.div_ceil(2) };
    let segmentation_type = if fractional {
        SegmentationType::Fractional {
            kind: FractionalType::parse(
                &text(obj, tags::SEGMENTATION_FRACTIONAL_TYPE).unwrap_or_default(),
            ),
            max: max as u8,
        }
    } else {
        SegmentationType::Binary
    };
    let mut ignored_tracking_uids = 0;
    let all_segments: Vec<Segment> = items(obj, tags::SEGMENT_SEQUENCE)
        .iter()
        .filter_map(|item| segment(item, &mut ignored_tracking_uids))
        .collect();
    let skipped_segments = items(obj, tags::SEGMENT_SEQUENCE)
        .iter()
        .filter(|s| number(s, tags::SEGMENT_NUMBER).is_some_and(|n| n > 255))
        .count();
    let shared = items(obj, tags::SHARED_FUNCTIONAL_GROUPS_SEQUENCE).first();
    let shared_segment = shared
        .and_then(|s| items(s, tags::SEGMENT_IDENTIFICATION_SEQUENCE).first())
        .and_then(|s| number(s, tags::REFERENCED_SEGMENT_NUMBER));

    // Frames of each segment: (frame, slice), and how each frame's pixels
    // lie on its slice's (`None`: same grid, or geometry unknown).
    let locator = SliceLocator::new(grid);
    let per_frame_groups = items(obj, tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE);
    let mut maps: Vec<Option<FrameMap>> = vec![None; per_frame_groups.len()];
    let mut frames_of: BTreeMap<u8, Vec<(usize, usize)>> = BTreeMap::new();
    for (f, frame) in per_frame_groups.iter().enumerate() {
        let label = items(frame, tags::SEGMENT_IDENTIFICATION_SEQUENCE)
            .first()
            .and_then(|s| number(s, tags::REFERENCED_SEGMENT_NUMBER))
            .or(shared_segment)
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| *n > 0);
        let (Some(label), Some(slice)) = (label, locator.locate(frame)) else {
            continue;
        };
        maps[f] = grid.planes[slice]
            .zip(frame_plane(frame, shared))
            .and_then(|(s, p)| FrameMap::between(&s, &p));
        frames_of.entry(label).or_default().push((f, slice));
    }

    // Labels and fractions of each layer, and the labels it holds.
    let mut layers: Vec<(Labelmap, Option<Labelmap>, Vec<u8>)> = Vec::new();
    let new_layer = || {
        (
            Labelmap::new(cols, rows, grid.len()),
            fractional.then(|| Labelmap::new(cols, rows, grid.len())),
            Vec::new(),
        )
    };
    // Frames read so far, of those placed on a slice.
    let total: usize = frames_of.values().map(Vec::len).sum();
    let mut done = 0;
    progress(0, total);
    for (&label, frames) in &frames_of {
        // Each frame of the segment once on its slice's grid, the empty ones
        // left out: every pass below reads these.
        let shown: Vec<(usize, Vec<(u32, u8)>)> = frames
            .iter()
            .filter_map(|&(f, k)| {
                done += 1;
                progress(done, total);
                let set = pixels.set_pixels(f, maps[f].as_ref(), cols, rows, bytes, threshold);
                (!set.is_empty()).then_some((k, set))
            })
            .collect();
        // The first layer where none of its pixels is another segment's.
        let fits = |map: &Labelmap| {
            shown.iter().all(|(k, set)| {
                let slice = map.slice(*k);
                set.iter().all(|&(p, _)| {
                    let l = slice[p as usize];
                    l == 0 || l == label
                })
            })
        };
        let index = super::layers::first_fit(layers.len(), |i| fits(&layers[i].0));
        if index == layers.len() {
            layers.push(new_layer());
        }
        let (map, fractions, labels) = &mut layers[index];
        labels.push(label);
        for (k, set) in &shown {
            let slice = map.slice_mut(*k);
            for &(p, _) in set {
                slice[p as usize] = label;
            }
            if let Some(fractions) = fractions {
                let slice = fractions.slice_mut(*k);
                for &(p, v) in set {
                    let v = u32::from(v);
                    slice[p as usize] =
                        ((v.min(max) * u32::from(FULL_FRACTION) + max / 2) / max) as u8;
                }
            }
        }
    }
    if layers.is_empty() {
        layers.push(new_layer());
    }
    // Segments go to the layer holding their pixels; those without any, to
    // the first.
    let layer_of = |number: u8| {
        layers
            .iter()
            .position(|(_, _, labels)| labels.contains(&number))
            .unwrap_or(0)
    };
    let mut segments_of: Vec<Vec<Segment>> = vec![Vec::new(); layers.len()];
    for segment in all_segments {
        segments_of[layer_of(segment.number)].push(segment);
    }
    let layers = layers
        .into_iter()
        .zip(segments_of)
        .map(|((map, fractions, _), segments)| SegLayer {
            map,
            segments,
            fractions,
        })
        .collect();
    Ok(DecodedSeg {
        layers,
        segmentation_type,
        skipped_segments,
        ignored_tracking_uids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seg::encode::tests::{open, stack, stack_with_order};
    use crate::seg::encode::{SegExportOptions, encode_seg, encode_seg_layers};
    use crate::seg::model::{Labelmap, SegLayerRef, Segment, Tracking};
    use dicom_core::value::PrimitiveValue;
    use dicom_core::{DataElement, VR};
    use dicom_dictionary_std::tags;

    fn sample() -> (Labelmap, Vec<Segment>) {
        let mut map = Labelmap::new(4, 4, 4);
        map.set(0, 0, 0, 1);
        map.set(1, 0, 0, 1);
        map.set(3, 3, 1, 2);
        map.set(2, 1, 3, 3);
        map.set(0, 3, 3, 1);
        let mut segments = vec![Segment::new(1), Segment::new(2), Segment::new(3)];
        segments[1].label = "Foie".into();
        segments[2].color = [10, 200, 30];
        (map, segments)
    }

    #[test]
    fn a_seg_truncated_inside_its_pixel_data_still_names_its_series() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        // Its Pixel Data made 64 KiB (the length the header gives), then
        // the file cut 16 bytes into it, as a partial download leaves it.
        let mut obj = open(&encoded.part10);
        obj.put(DataElement::new(
            tags::PIXEL_DATA,
            VR::OB,
            PrimitiveValue::from(vec![0u8; 64 * 1024]),
        ));
        let mut whole = Vec::new();
        obj.write_all(&mut whole).unwrap();
        assert!(referenced_series_uid(&whole).is_some());
        let cut = &whole[..whole.len() - 64 * 1024 + 16];
        assert_eq!(referenced_series_uid(cut).as_deref(), Some("1.2.3.4"));
        let reference = seg_reference(cut).unwrap();
        assert_eq!(reference.series_uid.as_deref(), Some("1.2.3.4"));
        // The whole decoder refuses it, without allocating the value.
        assert!(decode_seg(cut, &stack(4)).is_err());
    }

    #[test]
    fn decoding_on_a_grid_sent_as_json_matches_the_stack_and_reports_progress() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let grid = SegGrid::of(&stack(4)).unwrap();
        let json = serde_json::to_string(&grid).unwrap();
        let grid: SegGrid = serde_json::from_str(&json).unwrap();
        assert_eq!(grid.len(), 4);
        let mut seen = Vec::new();
        let on_grid =
            decode_seg_layers_on(&encoded.part10, &grid, &mut |d, t| seen.push((d, t))).unwrap();
        assert_eq!(
            on_grid,
            decode_seg_layers(&encoded.part10, &stack(4)).unwrap()
        );
        // From nothing to every frame, one step at a time.
        let total = seen.last().unwrap().1;
        assert!(total > 0);
        assert_eq!(seen.first(), Some(&(0, total)));
        assert_eq!(seen.last(), Some(&(total, total)));
        assert!(seen.windows(2).all(|w| w[1].0 == w[0].0 + 1));
    }

    #[test]
    fn whole_maps_are_read_the_other_way_exactly() {
        let (cols, rows) = (6, 6);
        let maps = [
            [1.0, 0.0, 0.0, 0.0, -1.0, 5.0],
            [-1.0, 0.0, 5.0, 0.0, 1.0, 0.0],
            [0.0, 1.0, 0.0, 1.0, 0.0, 0.0],
            [0.0, -1.0, 5.0, 1.0, 0.0, -2.0],
            [1.0, 0.0, 2.0, 0.0, 1.0, -1.0],
        ];
        for m in maps {
            let map = FrameMap { m };
            let inverse = map.inverse().expect("one-to-one");
            // Each slice pixel's frame pixel goes back to it, and a frame
            // pixel no slice pixel shows goes nowhere.
            let mut shown = vec![None; cols * rows];
            for p in 0..cols * rows {
                if let Some(q) = map.source(p, cols, rows) {
                    assert_eq!(inverse.target(q, cols, rows), Some(p), "{m:?}");
                    shown[q] = Some(p);
                }
            }
            for (q, p) in shown.iter().enumerate() {
                assert_eq!(inverse.target(q, cols, rows), *p, "{m:?} frame pixel {q}");
            }
        }
        // Another spacing, or two slice pixels on one frame pixel: no inverse.
        assert!(
            FrameMap {
                m: [0.5, 0.0, 0.0, 0.0, 1.0, 0.0]
            }
            .inverse()
            .is_none()
        );
        assert!(
            FrameMap {
                m: [2.0, 0.0, 0.0, 0.0, 1.0, 0.0]
            }
            .inverse()
            .is_none()
        );
    }

    #[test]
    fn row_sources_match_the_per_pixel_map() {
        let (cols, rows) = (7, 5);
        let maps = [
            // Rows reversed, columns reversed, transposed (square part), shifted.
            [1.0, 0.0, 0.0, 0.0, -1.0, 4.0],
            [-1.0, 0.0, 6.0, 0.0, 1.0, 0.0],
            [0.0, 1.0, 0.0, 1.0, 0.0, 0.0],
            [1.0, 0.0, 2.0, 0.0, 1.0, -1.0],
            // Other spacing: rounded positions, no exact half.
            [0.6, 0.0, 0.3, 0.0, 1.3, -0.2],
            [0.0, -0.7, 4.1, 1.1, 0.0, 0.4],
        ];
        for m in maps {
            let map = FrameMap { m };
            let mut row = vec![None; cols];
            for r in 0..rows {
                map.row_sources(r, cols, rows, &mut row);
                for (c, q) in row.iter().enumerate() {
                    assert_eq!(
                        *q,
                        map.source(r * cols + c, cols, rows),
                        "{m:?} at ({c}, {r})"
                    );
                }
            }
        }
    }

    #[test]
    fn encode_decode_roundtrip_is_identical() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let (decoded, decoded_segments) = decode_seg(&encoded.part10, &stack(4)).unwrap();
        assert_eq!(decoded, map);
        assert_eq!(decoded_segments.len(), 3);
        assert_eq!(decoded_segments[1].label, "Foie");
        assert_eq!(decoded_segments[1].number, 2);
        for (a, b) in decoded_segments[2].color.iter().zip(segments[2].color) {
            assert!((i16::from(*a) - i16::from(b)).abs() <= 1);
        }
        assert_eq!(
            referenced_series_uid(&encoded.part10).as_deref(),
            Some("1.2.3.4")
        );
    }

    #[test]
    fn decode_places_frames_by_source_uid_then_position() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        // Same instances listed in another order: matched by SOP Instance UID.
        let order = [3, 1, 0, 2];
        let (by_uid, _) = decode_seg(&encoded.part10, &stack_with_order(&order)).unwrap();
        for (j, &k) in order.iter().enumerate() {
            assert_eq!(by_uid.slice(j), map.slice(k), "slice {j}");
        }
        // Unknown UIDs: matched by position.
        let mut other = stack_with_order(&order);
        for m in &mut other.instances {
            m.sop_instance_uid.push_str(".x");
        }
        let (by_position, _) = decode_seg(&encoded.part10, &other).unwrap();
        assert_eq!(by_position, by_uid);
    }

    #[test]
    fn multiframe_sources_without_frame_number_match_by_position() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        // Pretend the first source instance is multi-frame: its UID alone no
        // longer identifies a slice, so positions are used.
        let mut multi = stack(4);
        multi.instances[0].pixel.as_mut().unwrap().number_of_frames = 2;
        let multi = crate::stack::ImageStack::from_series(multi.instances);
        assert_eq!(multi.len(), 5);
        let (decoded, _) = decode_seg(&encoded.part10, &multi).unwrap();
        assert_eq!(decoded.labelled(), map.labelled());
    }

    /// `part10` (a BINARY SEG of 4×4 frames on `stack`) rewritten with the
    /// same voxels but its frames stored with rows and/or columns reversed:
    /// orientation, positions and pixels changed together, as a SEG whose
    /// writer chose another orientation than the source images'.
    fn reoriented(part10: &[u8], flip_rows: bool, flip_cols: bool) -> Vec<u8> {
        let (rows, cols) = (4usize, 4usize);
        let mut obj = open(part10);
        let pixels = obj.element(tags::PIXEL_DATA).unwrap().to_bytes().unwrap();
        let mut flipped = vec![0u8; pixels.len()];
        let per_frame = rows * cols;
        for i in 0..pixels.len() * 8 {
            if pixels[i / 8] >> (i % 8) & 1 == 0 {
                continue;
            }
            let (f, p) = (i / per_frame, i % per_frame);
            let (r, c) = (p / cols, p % cols);
            let r = if flip_rows { rows - 1 - r } else { r };
            let c = if flip_cols { cols - 1 - c } else { c };
            let j = f * per_frame + r * cols + c;
            flipped[j / 8] |= 1 << (j % 8);
        }
        obj.put(DataElement::new(
            tags::PIXEL_DATA,
            VR::OB,
            PrimitiveValue::from(flipped),
        ));
        // Test stack: IOP 1\0\0\0\1\0, 1 mm pixels, top-left at (-2, -2).
        let (sx, sy) = (
            if flip_cols { -1.0 } else { 1.0 },
            if flip_rows { -1.0 } else { 1.0 },
        );
        let (x0, y0) = (
            if flip_cols { 1.0 } else { -2.0 },
            if flip_rows { 1.0 } else { -2.0 },
        );
        let orientation = crate::seg::encode::sequence(
            tags::PLANE_ORIENTATION_SEQUENCE,
            vec![crate::seg::encode::item([crate::seg::encode::decimals(
                tags::IMAGE_ORIENTATION_PATIENT,
                &[sx, 0.0, 0.0, 0.0, sy, 0.0],
            )])],
        );
        let mut shared = items(&obj, tags::SHARED_FUNCTIONAL_GROUPS_SEQUENCE)[0].clone();
        shared.put(orientation);
        let frames: Vec<InMemDicomObject> = items(&obj, tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE)
            .iter()
            .map(|frame| {
                let mut frame = frame.clone();
                let z = items(&frame, tags::PLANE_POSITION_SEQUENCE)[0]
                    .element(tags::IMAGE_POSITION_PATIENT)
                    .unwrap()
                    .to_multi_float64()
                    .unwrap()[2];
                frame.put(crate::seg::encode::sequence(
                    tags::PLANE_POSITION_SEQUENCE,
                    vec![crate::seg::encode::item([crate::seg::encode::decimals(
                        tags::IMAGE_POSITION_PATIENT,
                        &[x0, y0, z],
                    )])],
                ));
                frame
            })
            .collect();
        obj.put(DataElement::new(
            tags::SHARED_FUNCTIONAL_GROUPS_SEQUENCE,
            VR::SQ,
            dicom_core::value::DataSetSequence::from(vec![shared]),
        ));
        obj.put(DataElement::new(
            tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE,
            VR::SQ,
            dicom_core::value::DataSetSequence::from(frames),
        ));
        let mut bytes = Vec::new();
        obj.write_all(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn frames_stored_in_another_orientation_are_placed_by_their_geometry() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        for (flip_rows, flip_cols) in [(true, false), (false, true), (true, true)] {
            let bytes = reoriented(&encoded.part10, flip_rows, flip_cols);
            let (decoded, _) = decode_seg(&bytes, &stack(4)).unwrap();
            assert_eq!(decoded, map, "rows {flip_rows}, columns {flip_cols}");
            // By position too, when the source UIDs are unknown.
            let mut other = stack(4);
            for m in &mut other.instances {
                m.sop_instance_uid.push_str(".x");
            }
            let (decoded, _) = decode_seg(&bytes, &other).unwrap();
            assert_eq!(
                decoded, map,
                "by position, rows {flip_rows}, columns {flip_cols}"
            );
        }
    }

    #[test]
    fn metadata_frames_stored_in_another_orientation_are_placed_too() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let (json, frames) = metadata_and_frames(&reoriented(&encoded.part10, true, false));
        let (decoded, _) = SegMetadata::from_json(&json)
            .unwrap()
            .decode(&frames, &stack(4))
            .unwrap();
        assert_eq!(decoded, map);
    }

    #[test]
    fn decode_fractional_thresholds_at_half() {
        let mut map = Labelmap::new(4, 4, 1);
        map.set(0, 0, 0, 1);
        let encoded = encode_seg(
            &map,
            &[Segment::new(1)],
            &stack(1),
            &SegExportOptions::default(),
        )
        .unwrap();
        let mut obj = open(&encoded.part10);
        let mut pixels = vec![0u8; 16];
        pixels[0] = 200;
        pixels[1] = 127;
        pixels[5] = 128;
        obj.put(DataElement::new(
            tags::SEGMENTATION_TYPE,
            VR::CS,
            PrimitiveValue::from("FRACTIONAL"),
        ));
        obj.put(DataElement::new(
            tags::MAXIMUM_FRACTIONAL_VALUE,
            VR::US,
            PrimitiveValue::from(255u16),
        ));
        obj.put(DataElement::new(
            tags::BITS_ALLOCATED,
            VR::US,
            PrimitiveValue::from(8u16),
        ));
        obj.put(DataElement::new(
            tags::BITS_STORED,
            VR::US,
            PrimitiveValue::from(8u16),
        ));
        obj.put(DataElement::new(
            tags::HIGH_BIT,
            VR::US,
            PrimitiveValue::from(7u16),
        ));
        obj.put(DataElement::new(
            tags::PIXEL_DATA,
            VR::OB,
            PrimitiveValue::from(pixels),
        ));
        let mut bytes = Vec::new();
        obj.write_all(&mut bytes).unwrap();
        let (decoded, _) = decode_seg(&bytes, &stack(1)).unwrap();
        assert_eq!(decoded.get(0, 0, 0), 1);
        assert_eq!(decoded.get(1, 0, 0), 0);
        assert_eq!(decoded.get(1, 1, 0), 1);
        assert_eq!(decoded.labelled(), 2);
        // The layers keep the whole map: every non-zero pixel, its fraction.
        let layers = decode_seg_layers(&bytes, &stack(1)).unwrap().layers;
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].map.labelled(), 3);
        assert_eq!(layers[0].map.get(1, 0, 0), 1);
        let fractions = layers[0].fractions.as_ref().unwrap();
        assert_eq!(
            [
                fractions.get(0, 0, 0),
                fractions.get(1, 0, 0),
                fractions.get(1, 1, 0)
            ],
            [200, 127, 128]
        );
        assert_eq!(fractions.get(2, 0, 0), 0);
    }

    #[test]
    fn a_multi_class_seg_is_one_layer() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let decoded = decode_seg_layers(&encoded.part10, &stack(4)).unwrap();
        assert_eq!(decoded.segmentation_type, SegmentationType::Binary);
        assert_eq!(decoded.skipped_segments, 0);
        assert_eq!(decoded.layers.len(), 1);
        assert_eq!(decoded.layers[0].map, map);
        assert_eq!(decoded.layers[0].segments.len(), 3);
        assert_eq!(decoded.layers[0].fractions, None);
    }

    /// Two layers whose segments overlap on slice 0: a liver (1) and, in the
    /// other layer, a lesion (1) inside it and a vessel (2) beside it.
    fn overlapping() -> (Labelmap, Vec<Segment>, Labelmap, Vec<Segment>) {
        let mut liver = Labelmap::new(4, 4, 2);
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            liver.set(x, y, 0, 1);
        }
        let mut other = Labelmap::new(4, 4, 2);
        other.set(1, 1, 0, 1);
        other.set(3, 3, 1, 2);
        let mut liver_segments = vec![Segment::new(1)];
        liver_segments[0].label = "Foie".into();
        let mut other_segments = vec![Segment::new(1), Segment::new(2)];
        other_segments[0].label = "Lésion".into();
        other_segments[1].label = "Vaisseau".into();
        (liver, liver_segments, other, other_segments)
    }

    #[test]
    fn overlapping_segments_are_split_into_layers() {
        let (liver, liver_segments, other, other_segments) = overlapping();
        let layers = [
            SegLayerRef {
                map: &liver,
                segments: &liver_segments,
                fractions: None,
            },
            SegLayerRef {
                map: &other,
                segments: &other_segments,
                fractions: None,
            },
        ];
        let encoded = encode_seg_layers(&layers, &stack(2), &SegExportOptions::default()).unwrap();
        assert_eq!(encoded.frames, 3);
        let decoded = decode_seg_layers(&encoded.part10, &stack(2)).unwrap();
        // DICOM numbers 1 (liver), 2 (lesion), 3 (vessel). The lesion
        // overlaps the liver: second layer; the vessel overlaps nothing:
        // first layer.
        assert_eq!(decoded.layers.len(), 2);
        let labels = |l: &SegLayer| {
            l.segments
                .iter()
                .map(|s| s.label.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&decoded.layers[0]), ["Foie", "Vaisseau"]);
        assert_eq!(labels(&decoded.layers[1]), ["Lésion"]);
        let first = &decoded.layers[0].map;
        assert_eq!(first.count(1), 4);
        assert_eq!(first.get(3, 3, 1), 3);
        let second = &decoded.layers[1].map;
        assert_eq!(second.labelled(), 1);
        assert_eq!(second.get(1, 1, 0), 2);
        // Flattened, the later layer covers the earlier one.
        let (flat, segments) = decode_seg(&encoded.part10, &stack(2)).unwrap();
        assert_eq!(
            segments.iter().map(|s| s.number).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(flat.get(1, 1, 0), 2);
        assert_eq!(flat.count(1), 3);
    }

    #[test]
    fn fractions_round_trip_and_every_non_zero_pixel_is_kept() {
        let mut map = Labelmap::new(4, 4, 1);
        let mut fractions = Labelmap::new(4, 4, 1);
        // Fractions 1, 0.8, 0.5 and 0.2 (× 255).
        for (x, f) in [(0, 255u8), (1, 204), (2, 128), (3, 51)] {
            map.set(x, 0, 0, 1);
            fractions.set(x, 0, 0, f);
        }
        let options = SegExportOptions {
            segmentation_type: SegmentationType::Fractional {
                kind: FractionalType::Probability,
                max: 255,
            },
            ..SegExportOptions::default()
        };
        let layer = SegLayerRef {
            map: &map,
            segments: &[Segment::new(1)],
            fractions: Some(&fractions),
        };
        let encoded = encode_seg_layers(&[layer], &stack(1), &options).unwrap();
        let obj = open(&encoded.part10);
        let value = |tag| {
            obj.element(tag)
                .unwrap()
                .to_str()
                .unwrap()
                .trim()
                .to_string()
        };
        assert_eq!(value(tags::SEGMENTATION_TYPE), "FRACTIONAL");
        assert_eq!(value(tags::SEGMENTATION_FRACTIONAL_TYPE), "PROBABILITY");
        assert_eq!(value(tags::MAXIMUM_FRACTIONAL_VALUE), "255");
        assert_eq!(value(tags::BITS_ALLOCATED), "8");
        let decoded = decode_seg_layers(&encoded.part10, &stack(1)).unwrap();
        assert_eq!(decoded.segmentation_type, options.segmentation_type);
        let layer = &decoded.layers[0];
        // The whole map, the 0.2 pixel too…
        assert_eq!(layer.map.slice(0)[..5], [1, 1, 1, 1, 0]);
        let fractions = layer.fractions.as_ref().unwrap();
        assert_eq!(fractions.slice(0)[..5], [255, 204, 128, 51, 0]);
        // …which is out once read as binary (from 0.5).
        let (flat, _) = decoded.flatten();
        assert_eq!(flat.slice(0)[..4], [1, 1, 1, 0]);
    }

    #[test]
    fn fractions_scale_to_the_maximum_fractional_value() {
        let mut map = Labelmap::new(4, 4, 1);
        let mut fractions = Labelmap::new(4, 4, 1);
        for (x, f) in [(0, 255u8), (1, 153), (2, 1)] {
            map.set(x, 0, 0, 1);
            fractions.set(x, 0, 0, f);
        }
        // A labelled pixel without fraction map is fully in.
        map.set(0, 1, 0, 1);
        let options = SegExportOptions {
            segmentation_type: SegmentationType::Fractional {
                kind: FractionalType::Occupancy,
                max: 100,
            },
            ..SegExportOptions::default()
        };
        let segments = [Segment::new(1)];
        let with = SegLayerRef {
            map: &map,
            segments: &segments,
            fractions: Some(&fractions),
        };
        let encoded = encode_seg_layers(&[with], &stack(1), &options).unwrap();
        let obj = open(&encoded.part10);
        let pixels = obj.element(tags::PIXEL_DATA).unwrap().to_bytes().unwrap();
        // 1 → 100, 0.6 → 60, 1/255 → 1 (never 0 inside the segment); the
        // labelled pixel whose fraction map holds 0 is written 1 too.
        assert_eq!(pixels[..4], [100, 60, 1, 0]);
        assert_eq!(pixels[4], 1);
        let decoded = decode_seg_layers(&encoded.part10, &stack(1)).unwrap();
        assert_eq!(
            decoded.segmentation_type,
            SegmentationType::Fractional {
                kind: FractionalType::Occupancy,
                max: 100
            }
        );
        let fractions = decoded.layers[0].fractions.as_ref().unwrap();
        // 1 of 100 comes back as 3 / 255.
        assert_eq!(fractions.slice(0)[..3], [255, 153, 3]);
        assert_eq!(decoded.layers[0].map.slice(0)[..4], [1, 1, 1, 0]);
        let without = SegLayerRef {
            map: &map,
            segments: &segments,
            fractions: None,
        };
        let encoded = encode_seg_layers(&[without], &stack(1), &options).unwrap();
        let obj = open(&encoded.part10);
        let pixels = obj.element(tags::PIXEL_DATA).unwrap().to_bytes().unwrap();
        assert_eq!(pixels[..5], [100, 100, 100, 0, 100]);
    }

    /// RLE Lossless of one frame of `per_frame` bytes, a single segment in
    /// literal runs (PS3.5 G.3).
    fn rle_frame(frame: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 64];
        out[..4].copy_from_slice(&1u32.to_le_bytes());
        out[4..8].copy_from_slice(&64u32.to_le_bytes());
        for run in frame.chunks(128) {
            out.push((run.len() - 1) as u8);
            out.extend_from_slice(run);
        }
        if out.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    /// `part10` with its Pixel Data replaced by `fragments` in RLE Lossless.
    fn as_rle(part10: &[u8], offsets: Vec<u32>, fragments: Vec<Vec<u8>>) -> Vec<u8> {
        let mut obj = open(part10);
        obj.meta_mut()
            .set_transfer_syntax(&dicom_transfer_syntax_registry::entries::RLE_LOSSLESS);
        obj.put(DataElement::new(
            tags::PIXEL_DATA,
            VR::OB,
            dicom_core::value::Value::PixelSequence(dicom_core::value::PixelFragmentSequence::new(
                offsets, fragments,
            )),
        ));
        let mut bytes = Vec::new();
        obj.write_all(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn decodes_rle_encapsulated_segs() {
        // A FRACTIONAL SEG: 8-bit frames, one fragment each.
        let mut map = Labelmap::new(4, 4, 2);
        let mut fractions = Labelmap::new(4, 4, 2);
        for (x, f) in [(0, 255), (1, 153), (2, 204)] {
            map.set(x, 0, 1, 1);
            fractions.set(x, 0, 1, f);
        }
        map.set(3, 3, 0, 1);
        fractions.set(3, 3, 0, 255);
        let options = SegExportOptions {
            segmentation_type: SegmentationType::Fractional {
                kind: FractionalType::Probability,
                max: 255,
            },
            ..SegExportOptions::default()
        };
        let segments = [Segment::new(1)];
        let layer = SegLayerRef {
            map: &map,
            segments: &segments,
            fractions: Some(&fractions),
        };
        let encoded = encode_seg_layers(&[layer], &stack(2), &options).unwrap();
        let native = decode_seg_layers(&encoded.part10, &stack(2)).unwrap();
        let obj = open(&encoded.part10);
        let pixels = obj.element(tags::PIXEL_DATA).unwrap().to_bytes().unwrap();
        let frames: Vec<Vec<u8>> = pixels.chunks(16).map(rle_frame).collect();
        assert_eq!(frames.len(), 2);
        let rle = as_rle(&encoded.part10, vec![], frames.clone());
        assert_eq!(decode_seg_layers(&rle, &stack(2)).unwrap(), native);
        let fractions = native.layers[0].fractions.as_ref().unwrap();
        assert_eq!(fractions.slice(1)[..3], [255, 153, 204]);

        // The same frames split in two fragments each, found by the offset table.
        let mut offsets = Vec::new();
        let mut split = Vec::new();
        let mut position = 0u32;
        for frame in &frames {
            offsets.push(position);
            let (a, b) = frame.split_at(32);
            for part in [a, b] {
                position += 8 + part.len() as u32;
                split.push(part.to_vec());
            }
        }
        let rle = as_rle(&encoded.part10, offsets, split.clone());
        assert_eq!(decode_seg_layers(&rle, &stack(2)).unwrap(), native);
        // Without the table, the fragments cannot be put in their frames.
        let rle = as_rle(&encoded.part10, vec![], split);
        assert!(matches!(
            decode_seg_layers(&rle, &stack(2)),
            Err(SegError::Dicom(_))
        ));

        // A BINARY SEG: 1-bit frames, RLE of one byte per pixel or of the packed bits.
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let native = decode_seg_layers(&encoded.part10, &stack(4)).unwrap();
        let obj = open(&encoded.part10);
        let packed = obj.element(tags::PIXEL_DATA).unwrap().to_bytes().unwrap();
        let (cols, rows) = (map.cols, map.rows);
        let per_frame = cols * rows;
        let count = number(&obj, tags::NUMBER_OF_FRAMES).unwrap() as usize;
        let bit = |i: usize| packed[i / 8] >> (i % 8) & 1;
        let unpacked: Vec<Vec<u8>> = (0..count)
            .map(|f| (0..per_frame).map(|q| bit(f * per_frame + q)).collect())
            .collect();
        let rle = as_rle(
            &encoded.part10,
            vec![],
            unpacked.iter().map(|f| rle_frame(f)).collect(),
        );
        assert_eq!(decode_seg_layers(&rle, &stack(4)).unwrap(), native);
        let rle = as_rle(
            &encoded.part10,
            vec![],
            unpacked.iter().map(|f| rle_frame(&pack_bits(f))).collect(),
        );
        assert_eq!(decode_seg_layers(&rle, &stack(4)).unwrap(), native);
    }

    #[test]
    fn segments_numbered_above_255_are_counted_as_skipped() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let mut obj = open(&encoded.part10);
        let mut sequence: Vec<InMemDicomObject> = items(&obj, tags::SEGMENT_SEQUENCE).to_vec();
        let mut extra = sequence[0].clone();
        extra.put(DataElement::new(
            tags::SEGMENT_NUMBER,
            VR::US,
            PrimitiveValue::from(300u16),
        ));
        sequence.push(extra);
        obj.put(DataElement::new(
            tags::SEGMENT_SEQUENCE,
            VR::SQ,
            dicom_core::value::DataSetSequence::from(sequence),
        ));
        let mut bytes = Vec::new();
        obj.write_all(&mut bytes).unwrap();
        let decoded = decode_seg_layers(&bytes, &stack(4)).unwrap();
        assert_eq!(decoded.skipped_segments, 1);
        assert_eq!(decoded.layers[0].segments.len(), 3);
    }

    #[test]
    fn decode_rejects_non_seg() {
        let err = decode_seg(b"not dicom", &stack(1)).unwrap_err();
        assert!(matches!(err, SegError::Dicom(_)));
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let err = decode_seg(
            &encoded.part10,
            &crate::stack::ImageStack::from_series(vec![]),
        )
        .unwrap_err();
        assert!(matches!(err, SegError::Unsupported(_)));
    }

    /// The WADO-RS view of an encoded SEG: its metadata (without Pixel Data)
    /// and its frames, one buffer each.
    fn metadata_and_frames(part10: &[u8]) -> (crate::json::DicomJson, Vec<Vec<u8>>) {
        let obj = open(part10);
        let frames = obj
            .element(tags::NUMBER_OF_FRAMES)
            .unwrap()
            .to_int::<usize>()
            .unwrap();
        let rows = obj.element(tags::ROWS).unwrap().to_int::<usize>().unwrap();
        let cols = obj
            .element(tags::COLUMNS)
            .unwrap()
            .to_int::<usize>()
            .unwrap();
        let pixels = obj.element(tags::PIXEL_DATA).unwrap().to_bytes().unwrap();
        let bits = rows * cols;
        let frames = (0..frames)
            .map(|f| {
                let mut frame = vec![0u8; bits.div_ceil(8)];
                for p in 0..bits {
                    let i = f * bits + p;
                    if pixels[i / 8] >> (i % 8) & 1 == 1 {
                        frame[p / 8] |= 1 << (p % 8);
                    }
                }
                frame
            })
            .collect();
        (crate::json::json_of_object(&obj), frames)
    }

    #[test]
    fn metadata_and_frames_decode_like_the_part10_file() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let (json, frames) = metadata_and_frames(&encoded.part10);
        let seg = SegMetadata::from_json(&json).unwrap();
        assert_eq!(seg.frame_count() as usize, frames.len());
        assert_eq!(seg.referenced_series_uid().as_deref(), Some("1.2.3.4"));
        let order = [3, 1, 0, 2];
        let (decoded, decoded_segments) = seg.decode(&frames, &stack_with_order(&order)).unwrap();
        let (expected, expected_segments) =
            decode_seg(&encoded.part10, &stack_with_order(&order)).unwrap();
        assert_eq!(decoded, expected);
        assert_eq!(decoded_segments, expected_segments);
        assert_eq!(decoded_segments[1].label, "Foie");
    }

    #[test]
    fn metadata_without_per_frame_groups_is_refused() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let mut obj = open(&encoded.part10);
        let frames = obj
            .element(tags::NUMBER_OF_FRAMES)
            .unwrap()
            .to_int::<u32>()
            .unwrap();
        obj.remove_element(tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE);
        let err = SegMetadata::from_json(&crate::json::json_of_object(&obj)).unwrap_err();
        assert_eq!(
            err,
            SegError::UndescribedFrames {
                frames,
                described: 0
            }
        );
    }

    #[test]
    fn metadata_decode_wants_every_frame() {
        let (map, segments) = sample();
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let (json, mut frames) = metadata_and_frames(&encoded.part10);
        frames.pop();
        let seg = SegMetadata::from_json(&json).unwrap();
        assert!(matches!(
            seg.decode(&frames, &stack(4)),
            Err(SegError::Dicom(_))
        ));
        let ct = crate::json::DicomJson::from_value(serde_json::json!({
            "00080016": {"vr": "UI", "Value": [dicom_dictionary_std::uids::CT_IMAGE_STORAGE]}
        }))
        .unwrap();
        assert!(matches!(
            SegMetadata::from_json(&ct),
            Err(SegError::Unsupported(_))
        ));
    }

    const AUTO_BINARY: &[u8] = include_bytes!("../../tests/fixtures/seg/auto/auto-binary.dcm");
    const AUTO_FRACTIONAL: &[u8] =
        include_bytes!("../../tests/fixtures/seg/auto/auto-fractional.dcm");

    fn sct(value: &str, meaning: &str) -> Code {
        Code::new(value, "SCT", meaning)
    }

    /// What highdicom wrote of the three segments (`fixtures/seg/auto/EXPECTED.md`).
    fn check_auto_identity(segments: &[Segment]) {
        assert_eq!(segments.len(), 3);
        let category = sct("91723000", "Anatomical Structure");
        let abdomen = sct("818981001", "Abdomen");
        let [liver, lung, kidney] = segments else {
            unreachable!()
        };
        assert_eq!((liver.number, liver.label.as_str()), (1, "Foie"));
        assert_eq!((lung.number, lung.label.as_str()), (2, "Poumon, gauche"));
        assert_eq!((kidney.number, kidney.label.as_str()), (3, "Rein, droit"));
        for s in segments {
            assert_eq!(s.algorithm, AlgorithmType::Automatic);
            assert_eq!(s.algorithm_name.as_deref(), Some("Synthetic segmenter"));
            assert_eq!(s.category, category);
        }
        assert_eq!(liver.kind, sct("10200004", "Liver"));
        assert_eq!(lung.kind, sct("39607008", "Lung"));
        assert_eq!(kidney.kind, sct("64033007", "Kidney"));
        assert!(liver.type_modifiers.is_empty());
        assert_eq!(lung.type_modifiers, [sct("7771000", "Left")]);
        assert_eq!(kidney.type_modifiers, [sct("24028007", "Right")]);
        assert_eq!(liver.anatomic_region, Some(abdomen.clone()));
        assert_eq!(lung.anatomic_region, Some(sct("816094009", "Thorax")));
        assert_eq!(kidney.anatomic_region, Some(abdomen));
        assert!(
            segments
                .iter()
                .all(|s| s.anatomic_region_modifiers.is_empty())
        );
        for (s, id, uid) in [
            (liver, "liver-1", "1.2.826.0.1.3680043.10.511.30.1"),
            (lung, "lung-1", "1.2.826.0.1.3680043.10.511.30.2"),
            (kidney, "kidney-1", "1.2.826.0.1.3680043.10.511.30.3"),
        ] {
            assert_eq!(
                s.tracking,
                Some(Tracking {
                    id: id.into(),
                    uid: uid.into()
                })
            );
        }
    }

    #[test]
    fn foreign_auto_seg_keeps_modifiers_region_algorithm_and_tracking() {
        let decoded = decode_seg_layers(AUTO_BINARY, &stack(3)).unwrap();
        assert_eq!(decoded.layers.len(), 1);
        assert_eq!(decoded.ignored_tracking_uids, 0);
        let layer = &decoded.layers[0];
        check_auto_identity(&layer.segments);
        assert_eq!(
            [1, 2, 3].map(|n| layer.map.count(n)),
            [6, 4, 2],
            "voxels of Foie, Poumon, Rein"
        );
        // The FRACTIONAL variant, and the flattened form.
        let decoded = decode_seg_layers(AUTO_FRACTIONAL, &stack(3)).unwrap();
        assert_eq!(decoded.layers.len(), 1);
        check_auto_identity(&decoded.layers[0].segments);
        assert_eq!([1, 2, 3].map(|n| decoded.layers[0].map.count(n)), [6, 4, 2]);
        let (_, segments) = decode_seg(AUTO_BINARY, &stack(3)).unwrap();
        check_auto_identity(&segments);
    }

    #[test]
    fn an_invalid_tracking_uid_is_dropped_and_counted() {
        let (map, mut segments) = sample();
        segments[0].tracking = Some(Tracking {
            id: "a".into(),
            uid: "7.7.7.77.7".into(),
        });
        segments[1].tracking = Some(Tracking {
            id: "b".into(),
            uid: "7.7.7.88.8".into(),
        });
        let encoded = encode_seg(&map, &segments, &stack(4), &SegExportOptions::default()).unwrap();
        let good = decode_seg_layers(&encoded.part10, &stack(4)).unwrap();
        assert_eq!(good.ignored_tracking_uids, 0);
        assert_eq!(
            good.layers[0].segments[0].tracking.as_ref().unwrap().uid,
            "7.7.7.77.7"
        );
        // A leading zero makes the UID invalid (same length, so the file stays valid).
        let mut bytes = encoded.part10.clone();
        let at = bytes.windows(10).position(|w| w == b"7.7.7.77.7").unwrap();
        bytes[at..at + 10].copy_from_slice(b"7.7.7.07.7");
        let decoded = decode_seg_layers(&bytes, &stack(4)).unwrap();
        assert_eq!(decoded.ignored_tracking_uids, 1);
        let first = &decoded.layers[0].segments[0];
        assert_eq!(
            first.tracking,
            Some(Tracking {
                id: "a".into(),
                uid: String::new()
            })
        );
        assert!(decoded.layers[0].segments[1].tracking.is_some());
    }

    #[test]
    fn a_source_seg_reference_never_replaces_the_images_series() {
        use crate::seg::encode::SourceSegRef;
        let (map, segments) = sample();
        let options = SegExportOptions {
            source_seg: Some(SourceSegRef {
                series_uid: "1.5.5".into(),
                sop_class_uid: uids::SEGMENTATION_STORAGE.into(),
                sop_instance_uid: "1.5.5.1".into(),
            }),
            ..SegExportOptions::default()
        };
        let encoded = encode_seg(&map, &segments, &stack(4), &options).unwrap();
        let obj = open(&encoded.part10);
        let referenced = items(&obj, tags::REFERENCED_SERIES_SEQUENCE);
        assert_eq!(referenced.len(), 2);
        assert_eq!(
            text(&referenced[0], tags::SERIES_INSTANCE_UID).as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(
            text(&referenced[1], tags::SERIES_INSTANCE_UID).as_deref(),
            Some("1.5.5")
        );
        let source = &items(&referenced[1], tags::REFERENCED_INSTANCE_SEQUENCE)[0];
        assert_eq!(
            text(source, tags::REFERENCED_SOP_CLASS_UID).as_deref(),
            Some(uids::SEGMENTATION_STORAGE)
        );
        assert_eq!(
            text(source, tags::REFERENCED_SOP_INSTANCE_UID).as_deref(),
            Some("1.5.5.1")
        );
        // Every reader names the images' series...
        assert_eq!(
            referenced_series_uid(&encoded.part10).as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(
            seg_reference(&encoded.part10)
                .unwrap()
                .series_uid
                .as_deref(),
            Some("1.2.3.4")
        );
        // ...whatever the order the items come in.
        let mut swapped = open(&encoded.part10);
        let mut reversed: Vec<InMemDicomObject> = referenced.to_vec();
        reversed.reverse();
        swapped.put(DataElement::new(
            tags::REFERENCED_SERIES_SEQUENCE,
            VR::SQ,
            dicom_core::value::DataSetSequence::from(reversed),
        ));
        let mut bytes = Vec::new();
        swapped.write_all(&mut bytes).unwrap();
        assert_eq!(referenced_series_uid(&bytes).as_deref(), Some("1.2.3.4"));
        assert_eq!(
            seg_reference(&bytes).unwrap().series_uid.as_deref(),
            Some("1.2.3.4")
        );
    }

    /// FNV-1a of everything `decode_seg_layers` returns: layers (labels and
    /// fractions of every allocated slice), segments, type and counters.
    pub(crate) fn digest(decoded: &DecodedSeg) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        let map_bytes = |map: &Labelmap| {
            let (indices, pixels) = map.to_parts();
            let mut out =
                format!("{}x{}x{}:{indices:?}", map.cols, map.rows, map.slices).into_bytes();
            out.extend(pixels);
            out
        };
        eat(&decoded.layers.len().to_le_bytes());
        for layer in &decoded.layers {
            eat(&map_bytes(&layer.map));
            match &layer.fractions {
                Some(f) => eat(&map_bytes(f)),
                None => eat(b"none"),
            }
            eat(serde_json::to_string(&layer.segments).unwrap().as_bytes());
        }
        eat(format!(
            "{:?} {} {}",
            decoded.segmentation_type, decoded.skipped_segments, decoded.ignored_tracking_uids
        )
        .as_bytes());
        h
    }

    /// The layer rule moved to `seg::layers` without changing a byte of
    /// what is read: digests taken before the move.
    #[test]
    fn decode_seg_layers_unchanged() {
        let (liver, liver_segments, other, other_segments) = overlapping();
        let mut fractions = Labelmap::new(4, 4, 2);
        for (x, y, k, f) in [
            (0, 0, 0, 255),
            (1, 0, 0, 100),
            (0, 1, 0, 30),
            (1, 1, 0, 200),
        ] {
            fractions.set(x, y, k, f);
        }
        let mut other_fractions = Labelmap::new(4, 4, 2);
        other_fractions.set(1, 1, 0, 60);
        other_fractions.set(3, 3, 1, 255);
        let layers = |with_fractions: bool| {
            [
                SegLayerRef {
                    map: &liver,
                    segments: &liver_segments,
                    fractions: with_fractions.then_some(&fractions),
                },
                SegLayerRef {
                    map: &other,
                    segments: &other_segments,
                    fractions: with_fractions.then_some(&other_fractions),
                },
            ]
        };
        let overlapping_binary =
            encode_seg_layers(&layers(false), &stack(2), &SegExportOptions::default()).unwrap();
        let fractional_options = SegExportOptions {
            segmentation_type: crate::seg::SegmentationType::Fractional {
                kind: crate::seg::FractionalType::Probability,
                max: 255,
            },
            ..SegExportOptions::default()
        };
        let overlapping_fractional =
            encode_seg_layers(&layers(true), &stack(2), &fractional_options).unwrap();
        let digests: Vec<u64> = [
            (AUTO_BINARY, 3),
            (AUTO_FRACTIONAL, 3),
            (&overlapping_binary.part10[..], 2),
            (&overlapping_fractional.part10[..], 2),
        ]
        .into_iter()
        .map(|(bytes, slices)| digest(&decode_seg_layers(bytes, &stack(slices)).unwrap()))
        .collect();
        assert_eq!(
            digests,
            [
                0x6b5d_933a_0a9f_bb3d,
                0xd742_899a_38cb_614f,
                0x80ad_51b2_4479_20e3,
                0x2536_3e18_c8b3_0bfb
            ],
            "{digests:#x?}"
        );
    }
}
