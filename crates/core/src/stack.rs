//! Displayable frames of a series, in stack order, and orientation markers.

use std::ops::Range;

use dicom_dictionary_std::tags;

use crate::camera::Camera2D;
use crate::geometry::{ImagePlane, Vec3};
use crate::study::{InstanceMeta, is_localizer, is_video, localizers_apart};

/// One displayable frame: an instance of the stack and a 1-based frame number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRef {
    pub instance: usize,
    pub frame: u32,
}

/// Instances with pixel data, in display order, and their frames unrolled.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageStack {
    pub instances: Vec<InstanceMeta>,
    pub frames: Vec<FrameRef>,
    /// How the frames of each instance are placed (same order as
    /// `instances`): one entry per instance rather than one plane per frame,
    /// so a stack of millions of frames (hostile metadata) costs no plane
    /// table, and the planes follow the instances' own geometry.
    placements: Vec<Placement>,
    /// Localizer images set apart from a series that holds other images
    /// ([`localizers_apart`]), in the given order: none of their frames is
    /// in `frames`, so the stack, its volume (MPR, 3D) and its fusions
    /// keep the geometry of the series' slices.
    pub localizers: Vec<InstanceMeta>,
    /// Videos of the series ([`crate::study::is_video`]), in the given
    /// order: none of their frames is in `frames` (a video is no stack of
    /// frames to ask the server for, BF-13), the stills of a mixed series
    /// stay the stack, a video series has an empty one.
    pub videos: Vec<InstanceMeta>,
}

/// Where the frames of an instance lie, relative to its Image Plane.
#[derive(Debug, Clone, PartialEq)]
enum Placement {
    /// Every frame on the instance's plane.
    Instance,
    /// Frame `k` moved by `offsets[k]` mm along the normal (Grid Frame
    /// Offset Vector starting at 0).
    Relative(Vec<f64>),
    /// Frame `k` at z = `z[k]` (absolute Grid Frame Offset Vector, axial).
    AbsoluteZ(Vec<f64>),
}

impl Placement {
    /// Reads the Grid Frame Offset Vector of an RT Dose (PS3.3 C.8.8.3.2):
    /// offsets relative to Image Position (Patient) when the first is 0,
    /// absolute z coordinates otherwise (axial only). Any other instance,
    /// or a vector that does not fit, keeps every frame on its plane.
    fn of(meta: &InstanceMeta) -> Placement {
        let count = meta.pixel.as_ref().map_or(1, |p| p.number_of_frames).max(1) as usize;
        let Some(plane) = meta.plane else {
            return Placement::Instance;
        };
        if count < 2 || !increments_by_grid_offsets(meta) {
            return Placement::Instance;
        }
        let offsets = meta.raw.f64s(tags::GRID_FRAME_OFFSET_VECTOR);
        if offsets.len() != count || offsets.iter().any(|o| !o.is_finite()) {
            return Placement::Instance;
        }
        if offsets[0] == 0.0 {
            return Placement::Relative(offsets);
        }
        let axial = (plane.row_cosines - Vec3::new(1.0, 0.0, 0.0)).norm() < 1e-4
            && (plane.col_cosines - Vec3::new(0.0, 1.0, 0.0)).norm() < 1e-4;
        if axial {
            Placement::AbsoluteZ(offsets)
        } else {
            Placement::Instance
        }
    }

    /// Plane of 1-based frame `frame` of an instance whose plane is `plane`.
    fn plane(&self, plane: Option<ImagePlane>, frame: u32) -> Option<ImagePlane> {
        let plane = plane?;
        let k = (frame as usize).checked_sub(1)?;
        match self {
            Placement::Instance => Some(plane),
            Placement::Relative(offsets) => Some(ImagePlane {
                position: plane.position + plane.normal().scale(*offsets.get(k)?),
                ..plane
            }),
            Placement::AbsoluteZ(z) => Some(ImagePlane {
                position: Vec3::new(plane.position.x, plane.position.y, *z.get(k)?),
                ..plane
            }),
        }
    }
}

/// Geometry of each frame of an instance. A multi-frame instance whose
/// Frame Increment Pointer is Grid Frame Offset Vector (RT Dose) places its
/// frames along the normal: offsets relative to Image Position (Patient)
/// when the first is 0, absolute z coordinates otherwise (axial only, PS3.3
/// C.8.8.3.2). Any other instance gives every frame its own plane.
/// [`ImageStack::plane`] gives the same planes without building this list.
pub fn frame_planes(meta: &InstanceMeta) -> Vec<Option<ImagePlane>> {
    let count = meta.pixel.as_ref().map_or(1, |p| p.number_of_frames).max(1);
    let placement = Placement::of(meta);
    (1..=count)
        .map(|frame| placement.plane(meta.plane, frame))
        .collect()
}

/// Whether the metadata of `meta`, an RT Dose instance with pixels, leave
/// out what places its frames: Number of Frames, or for several frames a
/// Frame Increment Pointer to Grid Frame Offset Vector and as many offsets
/// as frames. Series metadata built from a server's stored main tags lose
/// long values (Orthanc keeps none over 256 bytes: a Grid Frame Offset
/// Vector of 40 frames or more comes back empty) while the instance's own
/// metadata, read from its file, hold them: those are to be asked instead.
pub fn lacks_frame_offsets(meta: &InstanceMeta) -> bool {
    if !crate::rtdose::is_rtdose(meta) || meta.pixel.is_none() {
        return false;
    }
    if meta.raw.u32(tags::NUMBER_OF_FRAMES).is_none() {
        return true;
    }
    let count = meta.pixel.as_ref().map_or(1, |p| p.number_of_frames) as usize;
    count >= 2
        && (!increments_by_grid_offsets(meta)
            || meta.raw.f64s(tags::GRID_FRAME_OFFSET_VECTOR).len() != count)
}

/// Whether Frame Increment Pointer (0028,0009) is Grid Frame Offset Vector
/// (`3004000C` in DICOM JSON, `(3004,000C)` from other writers).
fn increments_by_grid_offsets(meta: &InstanceMeta) -> bool {
    let key = crate::json::tag_key(tags::GRID_FRAME_OFFSET_VECTOR);
    meta.raw
        .strings(tags::FRAME_INCREMENT_POINTER)
        .iter()
        .any(|v| {
            let hex: String = v.chars().filter(char::is_ascii_hexdigit).collect();
            hex.eq_ignore_ascii_case(&key)
        })
}

/// Frames of a stack at most. Each instance is bounded by
/// [`crate::study::MAX_FRAMES`], but a series of many instances could still
/// sum to billions of frames and their per-frame tables: beyond this
/// (hostile metadata only; a large real series has a few thousand frames)
/// the remaining frames are dropped.
pub const MAX_STACK_FRAMES: usize = 1 << 22;

impl ImageStack {
    /// Keeps instances that have an Image Pixel module, in the given order,
    /// up to [`MAX_STACK_FRAMES`] frames (the instances holding only later
    /// frames are dropped too, never a video nor a localizer set apart). The localizers of a series that also holds
    /// other images go to [`ImageStack::localizers`] instead, its videos to
    /// [`ImageStack::videos`].
    pub fn from_series(instances: Vec<InstanceMeta>) -> ImageStack {
        ImageStack::from_series_capped(instances, MAX_STACK_FRAMES)
    }

    fn from_series_capped(mut instances: Vec<InstanceMeta>, max_frames: usize) -> ImageStack {
        crate::study::share_palettes(&mut instances);
        let apart = localizers_apart(&instances);
        let mut kept: Vec<InstanceMeta> = Vec::new();
        let mut frames: Vec<FrameRef> = Vec::new();
        let mut placements: Vec<Placement> = Vec::new();
        let mut localizers: Vec<InstanceMeta> = Vec::new();
        let mut videos: Vec<InstanceMeta> = Vec::new();
        for meta in instances.into_iter().filter(|m| m.pixel.is_some()) {
            if is_video(&meta) {
                videos.push(meta);
                continue;
            }
            if apart && is_localizer(&meta) {
                localizers.push(meta);
                continue;
            }
            let room = max_frames - frames.len();
            if room == 0 {
                // The videos and localizers after it are still kept.
                continue;
            }
            let count = meta.pixel.as_ref().map_or(1, |p| p.number_of_frames);
            let taken = (count as usize).min(room);
            let instance = kept.len();
            frames.extend((1..=taken as u32).map(|frame| FrameRef { instance, frame }));
            placements.push(Placement::of(&meta));
            kept.push(meta);
        }
        ImageStack {
            instances: kept,
            frames,
            placements,
            localizers,
            videos,
        }
    }

    /// Patient geometry of frame `index` (its own position for the frames
    /// of an RT Dose grid).
    pub fn plane(&self, index: usize) -> Option<ImagePlane> {
        let f = self.frames.get(index)?;
        let meta = self.instances.get(f.instance)?;
        self.placements.get(f.instance)?.plane(meta.plane, f.frame)
    }

    /// Frame indices of instance `instance`.
    pub fn frames_of(&self, instance: usize) -> Range<usize> {
        let start = self.frames.partition_point(|f| f.instance < instance);
        let end = self.frames.partition_point(|f| f.instance <= instance);
        start..end
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Instance holding frame `index`.
    pub fn meta(&self, index: usize) -> &InstanceMeta {
        &self.instances[self.frames[index].instance]
    }

    pub fn is_displayable(&self) -> bool {
        !self.frames.is_empty()
    }
}

/// Patient-direction letters (LPS) of a vector: dominant components first,
/// at most three, ignoring components below 0.25.
pub fn direction_label(v: Vec3) -> String {
    let v = v.normalized();
    let mut parts = [
        (v.x.abs(), if v.x > 0.0 { 'L' } else { 'R' }),
        (v.y.abs(), if v.y > 0.0 { 'P' } else { 'A' }),
        (v.z.abs(), if v.z > 0.0 { 'H' } else { 'F' }),
    ];
    parts.sort_by(|a, b| b.0.total_cmp(&a.0));
    parts
        .iter()
        .filter(|(m, _)| *m > 0.25)
        .map(|(_, c)| c)
        .collect()
}

/// Sine of 10°: the second letter of an edge label needs a larger component.
const EDGE_SECOND_SIN: f64 = 0.173_648_177_666_930_3;

/// Patient-direction letters (LPS) at an edge of a 2D image, as consoles show them on an
/// oblique plane: the dominant component, then the next one only beyond sin 10° (« AL »,
/// « PR »), two letters at most; empty for a null or non-finite vector.
pub fn edge_label(v: Vec3) -> String {
    let n = v.norm();
    if !(n.is_finite() && n > 1e-12) {
        return String::new();
    }
    let v = v.scale(1.0 / n);
    let mut parts = [
        (v.x.abs(), if v.x > 0.0 { 'L' } else { 'R' }),
        (v.y.abs(), if v.y > 0.0 { 'P' } else { 'A' }),
        (v.z.abs(), if v.z > 0.0 { 'H' } else { 'F' }),
    ];
    parts.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut label = String::from(parts[0].1);
    if parts[1].0 > EDGE_SECOND_SIN {
        label.push(parts[1].1);
    }
    label
}

/// Labels at the `[top, right, bottom, left]` edges of the viewport (`edge_label`: two
/// letters at most on an oblique plane); empty when the image has no patient geometry.
pub fn orientation_labels(plane: Option<&ImagePlane>, camera: &Camera2D) -> [String; 4] {
    let Some(plane) = plane else {
        return Default::default();
    };
    let origin = camera.screen_to_image((0.0, 0.0), (0.0, 0.0));
    let world = |screen: (f64, f64)| {
        let p = camera.screen_to_image(screen, (0.0, 0.0));
        let d = (p.0 - origin.0, p.1 - origin.1);
        plane.row_cosines.scale(d.0 * plane.col_spacing)
            + plane.col_cosines.scale(d.1 * plane.row_spacing)
    };
    let right = world((1.0, 0.0));
    let down = world((0.0, 1.0));
    [
        edge_label(-down),
        edge_label(right),
        edge_label(down),
        edge_label(-right),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera2D;
    use crate::json::DicomJson;
    use serde_json::json;

    pub(crate) fn instance(sop: &str, frames: u32, with_pixels: bool) -> InstanceMeta {
        let mut v = json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": [sop]},
            "00280008": {"vr": "IS", "Value": [frames]},
            "00200032": {"vr": "DS", "Value": [0, 0, 0]},
            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
            "00280030": {"vr": "DS", "Value": [1, 1]}
        });
        if with_pixels {
            v["00280010"] = json!({"vr": "US", "Value": [4]});
            v["00280011"] = json!({"vr": "US", "Value": [4]});
            v["00280100"] = json!({"vr": "US", "Value": [16]});
        }
        InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
    }

    /// RT Dose-like instance: `offsets` as Grid Frame Offset Vector,
    /// `pointer` as Frame Increment Pointer.
    fn grid(
        orientation: [f64; 6],
        position: [f64; 3],
        offsets: &[f64],
        pointer: Option<&str>,
    ) -> InstanceMeta {
        let mut v = json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["dose"]},
            "00280008": {"vr": "IS", "Value": [offsets.len()]},
            "00200032": {"vr": "DS", "Value": position},
            "00200037": {"vr": "DS", "Value": orientation},
            "00280030": {"vr": "DS", "Value": [3, 3]},
            "00280010": {"vr": "US", "Value": [2]},
            "00280011": {"vr": "US", "Value": [2]},
            "00280100": {"vr": "US", "Value": [32]},
            "3004000C": {"vr": "DS", "Value": offsets}
        });
        if let Some(p) = pointer {
            v["00280009"] = json!({"vr": "AT", "Value": [p]});
        }
        InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
    }

    const AXIAL: [f64; 6] = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

    fn zs(s: &ImageStack) -> Vec<f64> {
        (0..s.len())
            .map(|i| s.plane(i).unwrap().position.z)
            .collect()
    }

    #[test]
    fn relative_grid_offsets_place_each_frame() {
        let s = ImageStack::from_series(vec![grid(
            AXIAL,
            [-118.5, -118.5, 4.0],
            &[0.0, 3.0, 6.0],
            Some("3004000C"),
        )]);
        assert_eq!(zs(&s), vec![4.0, 7.0, 10.0]);
        let p = s.plane(2).unwrap();
        assert_eq!((p.position.x, p.position.y), (-118.5, -118.5));
        // The instance itself keeps the first frame's position.
        assert_eq!(s.meta(2).plane.unwrap().position.z, 4.0);
    }

    #[test]
    fn absolute_grid_offsets_are_z_positions() {
        let s = ImageStack::from_series(vec![grid(
            AXIAL,
            [-10.0, 5.0, 4.0],
            &[4.0, 7.0, 10.0],
            Some("(3004,000C)"),
        )]);
        assert_eq!(zs(&s), vec![4.0, 7.0, 10.0]);
        let p = s.plane(1).unwrap();
        assert_eq!((p.position.x, p.position.y), (-10.0, 5.0));
    }

    #[test]
    fn absolute_offsets_need_an_axial_orientation() {
        let coronal = [1.0, 0.0, 0.0, 0.0, 0.0, -1.0];
        let s = ImageStack::from_series(vec![grid(
            coronal,
            [0.0, 4.0, 0.0],
            &[4.0, 7.0],
            Some("3004000C"),
        )]);
        let ys: Vec<f64> = (0..2).map(|i| s.plane(i).unwrap().position.y).collect();
        assert_eq!(ys, vec![4.0, 4.0]);
    }

    #[test]
    fn offsets_follow_the_plane_normal() {
        // Rows along x, columns towards anterior: the normal points to the feet.
        let flipped = [1.0, 0.0, 0.0, 0.0, -1.0, 0.0];
        let s = ImageStack::from_series(vec![grid(
            flipped,
            [0.0, 0.0, 4.0],
            &[0.0, 3.0],
            Some("3004000C"),
        )]);
        assert_eq!(zs(&s), vec![4.0, 1.0]);
    }

    #[test]
    fn offsets_need_the_frame_increment_pointer() {
        for pointer in [None, Some("00181063")] {
            let s =
                ImageStack::from_series(vec![grid(AXIAL, [0.0, 0.0, 4.0], &[0.0, 3.0], pointer)]);
            assert_eq!(zs(&s), vec![4.0, 4.0]);
        }
    }

    #[test]
    fn offset_count_must_match_the_frames() {
        let mut m = grid(AXIAL, [0.0, 0.0, 4.0], &[0.0, 3.0, 6.0], Some("3004000C"));
        m.pixel.as_mut().unwrap().number_of_frames = 2;
        let s = ImageStack::from_series(vec![m]);
        assert_eq!(zs(&s), vec![4.0, 4.0]);
    }

    #[test]
    fn stack_planes_match_the_frame_planes_of_each_instance() {
        let instances = vec![
            instance("a", 2, true),
            grid(AXIAL, [1.0, 2.0, 4.0], &[0.0, 3.0, 6.0], Some("3004000C")),
            grid(AXIAL, [1.0, 2.0, 4.0], &[4.0, 9.0], Some("3004000C")),
        ];
        let expected: Vec<Option<ImagePlane>> = instances.iter().flat_map(frame_planes).collect();
        let s = ImageStack::from_series(instances);
        let planes: Vec<Option<ImagePlane>> = (0..s.len()).map(|i| s.plane(i)).collect();
        assert_eq!(planes, expected);
        assert_eq!(s.plane(s.len()), None);
    }

    #[test]
    fn stack_planes_follow_the_instance_geometry() {
        let mut s = ImageStack::from_series(vec![grid(
            AXIAL,
            [0.0, 0.0, 4.0],
            &[0.0, 3.0],
            Some("3004000C"),
        )]);
        s.instances[0].plane.as_mut().unwrap().position.z = 10.0;
        assert_eq!(zs(&s), vec![10.0, 13.0]);
        s.instances[0].plane = None;
        assert_eq!(s.plane(1), None);
    }

    /// `meta` as an RT Dose instance, its metadata changed by `edit`.
    fn rtdose(meta: InstanceMeta, edit: impl FnOnce(&mut serde_json::Value)) -> InstanceMeta {
        let mut v: serde_json::Value = serde_json::from_str(&meta.raw.to_json_string()).unwrap();
        v["00080060"] = json!({"vr": "CS", "Value": ["RTDOSE"]});
        edit(&mut v);
        InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
    }

    #[test]
    fn a_dose_without_its_offsets_asks_for_its_own_metadata() {
        let dose = || grid(AXIAL, [0.0, 0.0, 4.0], &[0.0, 3.0, 6.0], Some("3004000C"));
        // Complete: nothing to ask.
        assert!(!lacks_frame_offsets(&rtdose(dose(), |_| {})));
        // Orthanc's series metadata: the vector empty (« {"vr": "DS"} ») or left out.
        assert!(lacks_frame_offsets(&rtdose(dose(), |v| {
            v["3004000C"] = json!({"vr": "DS"});
        })));
        assert!(lacks_frame_offsets(&rtdose(dose(), |v| {
            v.as_object_mut().unwrap().remove("3004000C");
        })));
        // Fewer offsets than frames, no pointer, no frame count.
        assert!(lacks_frame_offsets(&rtdose(dose(), |v| {
            v["3004000C"] = json!({"vr": "DS", "Value": [0.0, 3.0]});
        })));
        assert!(lacks_frame_offsets(&rtdose(dose(), |v| {
            v.as_object_mut().unwrap().remove("00280009");
        })));
        assert!(lacks_frame_offsets(&rtdose(dose(), |v| {
            v.as_object_mut().unwrap().remove("00280008");
        })));
        // The pointer as PARADIM's Orthanc writes it is understood.
        assert!(!lacks_frame_offsets(&rtdose(dose(), |v| {
            v["00280009"] = json!({"vr": "AT", "Value": ["3004,000c"]});
        })));
        // A single-frame dose needs no offsets; other instances are never asked.
        let single = grid(AXIAL, [0.0, 0.0, 4.0], &[0.0], None);
        assert!(!lacks_frame_offsets(&rtdose(single, |v| {
            v.as_object_mut().unwrap().remove("3004000C");
        })));
        let mut ct = dose();
        ct.raw = DicomJson::from_value(json!({})).unwrap();
        assert!(!lacks_frame_offsets(&ct));
    }

    fn with_image_type(mut meta: InstanceMeta, image_type: &[&str]) -> InstanceMeta {
        let mut v: serde_json::Value = serde_json::from_str(&meta.raw.to_json_string()).unwrap();
        v["00080008"] = json!({"vr": "CS", "Value": image_type});
        meta.raw = DicomJson::from_value(v).unwrap();
        meta
    }

    #[test]
    fn localizers_of_a_series_of_slices_stand_apart() {
        let localizer = ["DERIVED", "PRIMARY", "LOCALIZER", "CT_SOM5 MPR"];
        let axial = ["DERIVED", "PRIMARY", "AXIAL", "CT_SOM5 MPR"];
        let s = ImageStack::from_series(vec![
            with_image_type(instance("l", 1, true), &localizer),
            with_image_type(instance("a", 1, true), &axial),
            with_image_type(instance("b", 1, true), &axial),
        ]);
        let sops: Vec<&str> = s
            .instances
            .iter()
            .map(|m| m.sop_instance_uid.as_str())
            .collect();
        assert_eq!(sops, ["a", "b"]);
        assert_eq!(s.len(), 2);
        assert_eq!(s.frames_of(0), 0..1);
        assert_eq!(s.meta(0).sop_instance_uid, "a");
        assert_eq!(s.localizers.len(), 1);
        assert_eq!(s.localizers[0].sop_instance_uid, "l");
    }

    #[test]
    fn a_series_of_localizers_stays_whole() {
        let scout = ["ORIGINAL", "PRIMARY", "LOCALIZER"];
        let s = ImageStack::from_series(vec![
            with_image_type(instance("l1", 1, true), &scout),
            with_image_type(instance("l2", 1, true), &scout),
        ]);
        assert_eq!(s.len(), 2);
        assert!(s.localizers.is_empty());
    }

    #[test]
    fn frames_of_each_instance() {
        let s = ImageStack::from_series(vec![
            instance("a", 2, true),
            instance("b", 3, true),
            instance("c", 1, true),
        ]);
        assert_eq!(s.frames_of(0), 0..2);
        assert_eq!(s.frames_of(1), 2..5);
        assert_eq!(s.frames_of(2), 5..6);
        assert_eq!(s.frames_of(3), 6..6);
    }

    #[test]
    fn single_frame_planes_are_the_instance_planes() {
        let s = ImageStack::from_series(vec![instance("a", 1, true), instance("b", 3, true)]);
        for i in 0..s.len() {
            assert_eq!(s.plane(i), s.meta(i).plane);
        }
        assert_eq!(s.plane(99), None);
    }

    #[test]
    fn stack_from_series_skips_non_images() {
        let s = ImageStack::from_series(vec![instance("a", 1, false), instance("b", 1, true)]);
        assert_eq!(s.len(), 1);
        assert_eq!(s.meta(0).sop_instance_uid, "b");
        assert!(s.is_displayable());
        assert!(!ImageStack::from_series(vec![instance("a", 1, false)]).is_displayable());
    }

    #[test]
    fn stack_from_multiframe_instance() {
        let s = ImageStack::from_series(vec![instance("m", 3, true), instance("s", 1, true)]);
        let frames: Vec<(usize, u32)> = s.frames.iter().map(|f| (f.instance, f.frame)).collect();
        assert_eq!(frames, vec![(0, 1), (0, 2), (0, 3), (1, 1)]);
        assert_eq!(s.meta(3).sop_instance_uid, "s");
    }

    #[test]
    fn direction_labels() {
        assert_eq!(direction_label(Vec3::new(1.0, 0.0, 0.0)), "L");
        assert_eq!(direction_label(Vec3::new(0.0, -1.0, 0.0)), "A");
        assert_eq!(direction_label(Vec3::new(0.0, 0.0, -1.0)), "F");
        assert_eq!(direction_label(Vec3::new(0.7, 0.7, 0.0)), "LP");
        assert_eq!(direction_label(Vec3::new(0.9, -0.3, 0.1)), "LA");
    }

    fn axial() -> ImagePlane {
        instance("a", 1, true).plane.unwrap()
    }

    #[test]
    fn axial_orientation_labels() {
        let c = Camera2D::fit((4, 4), (100.0, 100.0), 1.0);
        assert_eq!(orientation_labels(Some(&axial()), &c), ["A", "L", "P", "R"]);
    }

    #[test]
    fn orientation_labels_follow_rotation_and_flip() {
        let mut c = Camera2D::fit((4, 4), (100.0, 100.0), 1.0);
        c.rotate_right();
        assert_eq!(orientation_labels(Some(&axial()), &c), ["R", "A", "L", "P"]);
        let mut c = Camera2D::fit((4, 4), (100.0, 100.0), 1.0);
        c.flip_horizontal();
        assert_eq!(orientation_labels(Some(&axial()), &c), ["A", "R", "P", "L"]);
    }

    #[test]
    fn orientation_labels_of_an_oblique_plane() {
        let c = Camera2D::fit((4, 4), (100.0, 100.0), 1.0);
        let image = |row: Vec3, col: Vec3| ImagePlane {
            row_cosines: row,
            col_cosines: col,
            ..axial()
        };
        // A coronal image turned by 30° about z: rows towards the left and back.
        let t = 30f64.to_radians();
        let down = Vec3::new(0.0, 0.0, -1.0);
        let turned = image(Vec3::new(t.cos(), t.sin(), 0.0), down);
        assert_eq!(
            orientation_labels(Some(&turned), &c),
            ["H", "LP", "F", "RA"]
        );
        // A sagittal image turned the other way: « AL » / « PR ».
        let sagittal = image(Vec3::new(t.sin(), -t.cos(), 0.0), down);
        assert_eq!(
            orientation_labels(Some(&sagittal), &c),
            ["H", "AL", "F", "PR"]
        );
        // Below sin 10° the second letter goes; never a third one.
        let s = 8f64.to_radians();
        let slight = image(
            Vec3::new(s.cos(), s.sin(), 0.0),
            Vec3::new(-s.sin(), s.cos(), 0.0),
        );
        assert_eq!(orientation_labels(Some(&slight), &c), ["A", "L", "P", "R"]);
        let double = Vec3::new(0.8, 0.5, 0.33).normalized();
        assert_eq!(edge_label(double), "LP");
        assert_eq!(edge_label(-double), "RA");
        assert_eq!(edge_label(Vec3::new(0.0, 0.0, 0.0)), "");
        // The 3D keeps its three letters.
        assert_eq!(direction_label(double), "LPH");
    }

    #[test]
    fn orientation_without_plane_is_empty() {
        let c = Camera2D::fit((4, 4), (100.0, 100.0), 1.0);
        assert_eq!(orientation_labels(None, &c), ["", "", "", ""]);
    }

    #[test]
    fn frames_beyond_the_stack_cap_are_dropped() {
        let instances = vec![
            instance("a", 3, true),
            instance("b", 3, true),
            instance("c", 3, true),
        ];
        let s = ImageStack::from_series_capped(instances, 5);
        assert_eq!(s.len(), 5);
        assert_eq!(s.instances.len(), 2);
        assert_eq!(s.frames_of(1), 3..5);
        assert_eq!(
            s.frames[4],
            FrameRef {
                instance: 1,
                frame: 2
            }
        );
        assert!(s.plane(4).is_some());
        assert_eq!(MAX_STACK_FRAMES, 1 << 22);
    }

    #[test]
    fn videos_beyond_the_stack_cap_are_kept() {
        let video = |sop: &str| {
            let mut v: serde_json::Value =
                serde_json::from_str(&instance(sop, 10, true).raw.to_json_string()).unwrap();
            v["00080016"] = json!({"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1.1"]});
            InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
        };
        let instances = vec![
            instance("a", 3, true),
            instance("b", 3, true),
            video("v1"),
            instance("c", 3, true),
            video("v2"),
        ];
        let s = ImageStack::from_series_capped(instances, 3);
        assert_eq!(s.len(), 3);
        let videos: Vec<&str> = s
            .videos
            .iter()
            .map(|m| m.sop_instance_uid.as_str())
            .collect();
        assert_eq!(videos, ["v1", "v2"]);
    }
}
