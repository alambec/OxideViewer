//! Links of a structured report to images, regions and 3D points: which
//! series a link shows (`link_state`), in which grid cell (`target_cell`),
//! at which slice, and the region highlighted there (`Highlight`); what
//! opening a report loads after it (`report_follow`). Pure, tested natively;
//! `pages/viewer.rs` wires it to the cells.

use oxideviewer_core::annotation::image_to_world;
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::reference::nearest_parallel_slice;
use oxideviewer_core::sr::view::{LinkTarget, NodeId, Outline, Region, outline_image};
use oxideviewer_core::sr::{ContentItem, ContentValue, ImageRef, SrDocument};
use oxideviewer_core::stack::{FrameRef, ImageStack};

/// Whether a link can be followed, and to which series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    Ready {
        series_uid: String,
    },
    /// The report places the instance in a series that is not in the study.
    OutsideStudy,
    /// Neither the report nor the series loaded so far know the instance
    /// (or, for a 3D point, its frame of reference).
    NotFound,
}

/// What the viewer is asked about the series it has loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup<'a> {
    /// The series holding this SOP instance.
    Instance(&'a str),
    /// A series in this frame of reference, the one of the target cell first.
    FrameOfReference(&'a str),
    /// The series under a segmentation loaded from this SEG instance.
    Segmentation(&'a str),
}

/// Series of the study a link may name: image series for images, SEG series
/// for segments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StudySeries {
    pub images: Vec<String>,
    pub segmentations: Vec<String>,
}

/// Series of the target of a link. An instance's series comes from the
/// report's evidence (`doc.series_of`) when that series is in the study with
/// the right kind (an image series for an image, a SEG series for a
/// segment), otherwise from what is loaded (`loaded`): the stack holding the
/// image, or the series under a segmentation loaded from that SEG. A 3D
/// point goes to a loaded series of its frame of reference.
pub fn link_state(
    target: &LinkTarget,
    doc: &SrDocument,
    study: &StudySeries,
    loaded: impl Fn(Lookup<'_>) -> Option<String>,
) -> LinkState {
    let (sop_uid, kind, lookup) = match target {
        LinkTarget::Image {
            sop_instance_uid, ..
        } => (
            sop_instance_uid,
            &study.images,
            Lookup::Instance(sop_instance_uid),
        ),
        LinkTarget::Segment {
            sop_instance_uid, ..
        } => (
            sop_instance_uid,
            &study.segmentations,
            Lookup::Segmentation(sop_instance_uid),
        ),
        LinkTarget::World {
            frame_of_reference_uid,
            ..
        } => {
            return loaded(Lookup::FrameOfReference(frame_of_reference_uid))
                .map_or(LinkState::NotFound, |series_uid| LinkState::Ready {
                    series_uid,
                });
        }
    };
    let evidence = doc.series_of(sop_uid);
    if let Some(series_uid) = evidence.filter(|s| kind.iter().any(|uid| uid == s)) {
        return LinkState::Ready {
            series_uid: series_uid.to_owned(),
        };
    }
    match loaded(lookup) {
        Some(series_uid) => LinkState::Ready { series_uid },
        None if evidence.is_some() => LinkState::OutsideStudy,
        None => LinkState::NotFound,
    }
}

/// Cell where a link shows `series_uid`: a visible cell already showing it
/// (not an MPR plane, whose UID is `mpr:…`), the last active image cell
/// first; otherwise the last active image cell; otherwise the first visible
/// cell that is not a report; otherwise `None`.
pub fn target_cell(
    cells: &[Option<String>],
    visible: usize,
    is_report: impl Fn(&str) -> bool,
    last_image_cell: Option<usize>,
    series_uid: &str,
) -> Option<usize> {
    let visible = visible.min(cells.len());
    let shown = |i: usize| cells[i].as_deref();
    let last = last_image_cell.filter(|&i| i < visible);
    // MPR plane UIDs (`mpr:…`) never equal an acquired series' UID.
    if let Some(i) = last.filter(|&i| shown(i) == Some(series_uid)) {
        return Some(i);
    }
    if let Some(i) = (0..visible).find(|&i| shown(i) == Some(series_uid)) {
        return Some(i);
    }
    let not_report = |i: &usize| !shown(*i).is_some_and(&is_report);
    last.filter(not_report)
        .or_else(|| (0..visible).find(not_report))
}

/// Cell the right panel describes: `active`, unless it shows a report or a
/// document: then the last active image cell if it is visible and still
/// shows images, else the first visible cell showing images; `active` when
/// no cell does (the panel then has nothing of images to show).
pub fn panel_cell_of(
    cells: &[Option<String>],
    visible: usize,
    active: usize,
    last_image_cell: Option<usize>,
    is_report: impl Fn(&str) -> bool,
) -> usize {
    let visible = visible.min(cells.len());
    let shows_images = |i: &usize| cells[*i].as_deref().is_some_and(|uid| !is_report(uid));
    if active >= cells.len() || !cells[active].as_deref().is_some_and(&is_report) {
        return active;
    }
    last_image_cell
        .filter(|&i| i < visible)
        .filter(shows_images)
        .or_else(|| (0..visible).find(shows_images))
        .unwrap_or(active)
}

/// Cell where a report opened from the series panel goes: the active cell if
/// it shows a report, else the first visible cell showing a report (a report
/// replaces a report, never an image), else the first empty visible cell;
/// `None` when every visible cell shows images.
pub fn report_cell(
    cells: &[Option<String>],
    visible: usize,
    is_report: impl Fn(&str) -> bool,
    active: usize,
) -> Option<usize> {
    let visible = visible.min(cells.len());
    let shows_report = |i: &usize| cells[*i].as_deref().is_some_and(&is_report);
    Some(active)
        .filter(|&i| i < visible)
        .filter(shows_report)
        .or_else(|| (0..visible).find(shows_report))
        .or_else(|| (0..visible).find(|&i| cells[i].is_none()))
}

/// Region of a report drawn over the slice it refers to, until another link
/// is followed or the cell shows another series.
#[derive(Clone, Debug, PartialEq)]
pub struct Highlight {
    pub series_uid: String,
    pub slice: usize,
    /// In patient space.
    pub outline: Outline<Vec3>,
}

/// A followable link that was clicked, with the series it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkClick {
    pub node: NodeId,
    pub target: LinkTarget,
    pub series_uid: String,
}

/// Slice of `stack` showing instance `sop_uid`, at the first of `frames`
/// (1-based; none means the first frame).
pub fn slice_of(stack: &ImageStack, sop_uid: &str, frames: &[u32]) -> Option<usize> {
    let instance = stack
        .instances
        .iter()
        .position(|m| m.sop_instance_uid == sop_uid)?;
    let frame = frames.first().copied().unwrap_or(1);
    let of_instance = |f: &FrameRef| f.instance == instance;
    stack
        .frames
        .iter()
        .position(|f| of_instance(f) && f.frame == frame)
        .or_else(|| stack.frames.iter().position(of_instance))
}

/// Contour of a SCOORD region (image pixels) in patient space, on `plane`.
pub fn image_outline(region: &Region, plane: Option<&ImagePlane>) -> Outline<Vec3> {
    outline_image(&region.graphic_type, &region.points).map(|p| image_to_world(plane, p))
}

/// Mean of points; `None` without points.
pub fn centroid<P: Copy>(
    points: &[P],
    add: impl Fn(P, P) -> P,
    scale: impl Fn(P, f64) -> P,
) -> Option<P> {
    let (&first, rest) = points.split_first()?;
    let sum = rest.iter().fold(first, |acc, &p| add(acc, p));
    Some(scale(sum, 1.0 / points.len() as f64))
}

/// Slice of `stack` passing closest to the centroid of 3D `points`, among
/// images parallel to the first one.
pub fn world_slice(stack: &ImageStack, points: &[Vec3]) -> Option<usize> {
    let normal = stack.instances.first()?.plane?.normal();
    let centre = centroid(points, |a, b| a + b, Vec3::scale)?;
    nearest_parallel_slice(stack, normal, centre)
}

/// Centre of a region given in pixels of a slide level, in base-level
/// pixels (the slide camera's space); `scale_xy` is the level's size of a
/// pixel in base pixels.
pub fn slide_centre(points: &[(f64, f64)], scale_xy: (f64, f64)) -> Option<(f64, f64)> {
    let (x, y) = centroid(
        points,
        |a, b| (a.0 + b.0, a.1 + b.1),
        |p, k| (p.0 * k, p.1 * k),
    )?;
    Some((x * scale_xy.0, y * scale_xy.1))
}

/// What opening a report loads after it, so that what it is about shows
/// without a click on one of its links.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportFollow {
    /// A SEG instance, loaded over the series it lies on (which it brings).
    Segmentation { series_uid: String, sop_uid: String },
    /// An image series; `image`: the instance and frames of the first image
    /// the report names in its content, shown there (none when only its
    /// evidence names the series).
    Images {
        series_uid: String,
        image: Option<(String, Vec<u32>)>,
    },
}

/// What a report refers to (see [`ReportFollow`]), the series checked
/// against the study's (`study`): the SEG of its first segment reference
/// (IMAGE item with a segment number, TID 1411), else the series of its first
/// image reference, else the first SEG, then the first image series of its
/// evidence; `None` when it names nothing of the study.
pub fn report_follow(doc: &SrDocument, study: &StudySeries) -> Option<ReportFollow> {
    fn walk<'a>(item: &'a ContentItem, out: &mut Vec<&'a ImageRef>) {
        if let ContentValue::Image(r) = &item.value {
            out.push(r);
        }
        for child in &item.children {
            walk(child, out);
        }
    }
    let mut refs = Vec::new();
    walk(&doc.root, &mut refs);
    let in_kind = |sop: &str, kind: &[String]| {
        doc.series_of(sop)
            .filter(|s| kind.iter().any(|uid| uid == s))
            .map(str::to_owned)
    };
    let segment = refs.iter().filter(|r| r.segment.is_some()).find_map(|r| {
        Some(ReportFollow::Segmentation {
            series_uid: in_kind(&r.sop_instance_uid, &study.segmentations)?,
            sop_uid: r.sop_instance_uid.clone(),
        })
    });
    let image = || {
        refs.iter().filter(|r| r.segment.is_none()).find_map(|r| {
            Some(ReportFollow::Images {
                series_uid: in_kind(&r.sop_instance_uid, &study.images)?,
                image: Some((r.sop_instance_uid.clone(), r.frames.clone())),
            })
        })
    };
    let evidence_seg = || {
        doc.evidence.iter().find_map(|e| {
            study
                .segmentations
                .contains(&e.series_uid)
                .then(|| ReportFollow::Segmentation {
                    series_uid: e.series_uid.clone(),
                    sop_uid: e.sop_instance_uid.clone(),
                })
        })
    };
    let evidence_images = || {
        doc.evidence.iter().find_map(|e| {
            study
                .images
                .contains(&e.series_uid)
                .then(|| ReportFollow::Images {
                    series_uid: e.series_uid.clone(),
                    image: None,
                })
        })
    };
    segment
        .or_else(image)
        .or_else(evidence_seg)
        .or_else(evidence_images)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::seg::Code;
    use oxideviewer_core::sr::{Evidence, Relationship};

    fn cells(list: &[&str]) -> Vec<Option<String>> {
        list.iter().map(|s| Some((*s).to_owned())).collect()
    }

    fn report(evidence: &[(&str, &str)]) -> SrDocument {
        SrDocument {
            study_uid: "1".into(),
            series_uid: "sr".into(),
            sop_instance_uid: "sr.1".into(),
            series_description: String::new(),
            template: None,
            root: ContentItem::container(
                Relationship::Contains,
                Code::new("X", "99TEST", "Report"),
                Vec::new(),
            ),
            header: Default::default(),
            evidence: evidence
                .iter()
                .map(|(series, sop)| Evidence {
                    study_uid: "1".into(),
                    series_uid: (*series).into(),
                    sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".into(),
                    sop_instance_uid: (*sop).into(),
                })
                .collect(),
        }
    }

    fn image(sop: &str) -> LinkTarget {
        LinkTarget::Image {
            sop_instance_uid: sop.into(),
            frames: Vec::new(),
            region: None,
        }
    }

    fn ready(series: &str) -> LinkState {
        LinkState::Ready {
            series_uid: series.into(),
        }
    }

    fn study(images: &[&str], segmentations: &[&str]) -> StudySeries {
        let owned = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect();
        StudySeries {
            images: owned(images),
            segmentations: owned(segmentations),
        }
    }

    const IS_SR: fn(&str) -> bool = |uid| uid == "sr";

    #[test]
    fn target_cell_prefers_a_cell_showing_the_series() {
        let shown = cells(&["a", "sr", "a"]);
        assert_eq!(target_cell(&shown, 3, IS_SR, Some(0), "a"), Some(0));
        assert_eq!(target_cell(&shown, 3, IS_SR, Some(2), "a"), Some(2));
        // Another series goes to the last image cell…
        assert_eq!(target_cell(&shown, 3, IS_SR, Some(2), "b"), Some(2));
        // …and a cell showing the series wins over it.
        let shown = cells(&["a", "sr", "b"]);
        assert_eq!(target_cell(&shown, 3, IS_SR, Some(0), "b"), Some(2));
        // Cells outside the layout do not count.
        assert_eq!(target_cell(&shown, 2, IS_SR, Some(0), "b"), Some(0));
    }

    #[test]
    fn target_cell_ignores_mpr_planes() {
        let shown = cells(&["mpr:axial:a", "sr"]);
        // Cell 0 is chosen as the last image cell, not as showing `a`.
        assert_eq!(target_cell(&shown, 2, IS_SR, Some(0), "a"), Some(0));
        assert_eq!(
            target_cell(&shown, 2, IS_SR, None, "a"),
            Some(0),
            "first cell that is not a report"
        );
    }

    #[test]
    fn target_cell_without_image_cell() {
        assert_eq!(target_cell(&cells(&["sr"]), 1, IS_SR, None, "a"), None);
        // A last image cell now showing a report is not a target.
        assert_eq!(
            target_cell(&cells(&["sr", "sr"]), 2, IS_SR, Some(1), "a"),
            None
        );
        // An empty cell is.
        let shown = vec![Some("sr".to_owned()), None];
        assert_eq!(target_cell(&shown, 2, IS_SR, None, "a"), Some(1));
    }

    #[test]
    fn the_panel_follows_the_image_cell_while_a_report_is_active() {
        let shown = cells(&["a", "sr", "b"]);
        // An image cell active: itself.
        assert_eq!(panel_cell_of(&shown, 3, 2, Some(0), IS_SR), 2);
        // The report active: the last image cell…
        assert_eq!(panel_cell_of(&shown, 3, 1, Some(2), IS_SR), 2);
        assert_eq!(panel_cell_of(&shown, 3, 1, Some(0), IS_SR), 0);
        // …if still visible and showing images, else the first image cell.
        assert_eq!(panel_cell_of(&shown, 2, 1, Some(2), IS_SR), 0);
        assert_eq!(
            panel_cell_of(&cells(&["a", "sr", "sr"]), 3, 1, Some(2), IS_SR),
            0
        );
        assert_eq!(panel_cell_of(&shown, 3, 1, None, IS_SR), 0);
        // No image cell: the report itself.
        assert_eq!(panel_cell_of(&cells(&["sr"]), 1, 0, None, IS_SR), 0);
        let empty = vec![None, Some("sr".to_owned())];
        assert_eq!(panel_cell_of(&empty, 2, 1, Some(0), IS_SR), 1);
    }

    #[test]
    fn a_report_replaces_the_shown_report() {
        // The active cell shows the image: the report cell is reused.
        assert_eq!(report_cell(&cells(&["a", "sr"]), 2, IS_SR, 0), Some(1));
        // The active report is preferred over another one.
        assert_eq!(
            report_cell(&cells(&["sr", "a", "sr"]), 3, IS_SR, 2),
            Some(2)
        );
        assert_eq!(
            report_cell(&cells(&["sr", "a", "sr"]), 3, IS_SR, 1),
            Some(0)
        );
        // No report shown: an empty cell, never an image.
        let shown = vec![Some("a".to_owned()), None];
        assert_eq!(report_cell(&shown, 2, IS_SR, 0), Some(1));
        assert_eq!(report_cell(&cells(&["a", "b"]), 2, IS_SR, 0), None);
        // Cells outside the layout do not count.
        assert_eq!(report_cell(&cells(&["a", "b", "sr"]), 2, IS_SR, 0), None);
    }

    #[test]
    fn links_outside_the_study_are_disabled() {
        let study = study(&["ct"], &[]);
        let nothing = |_: Lookup<'_>| None;
        let doc = report(&[("ct", "ct.20"), ("prior", "prior.3")]);
        assert_eq!(
            link_state(&image("ct.20"), &doc, &study, nothing),
            ready("ct")
        );
        assert_eq!(
            link_state(&image("prior.3"), &doc, &study, nothing),
            LinkState::OutsideStudy
        );
        assert_eq!(
            link_state(&image("other.1"), &doc, &study, nothing),
            LinkState::NotFound
        );
        // Found in a loaded series, whatever the evidence says.
        let loaded = |l: Lookup<'_>| (l == Lookup::Instance("prior.3")).then(|| "ct".to_owned());
        assert_eq!(
            link_state(&image("prior.3"), &doc, &study, loaded),
            ready("ct")
        );
        let loaded = |l: Lookup<'_>| (l == Lookup::Instance("other.1")).then(|| "ct".to_owned());
        assert_eq!(
            link_state(&image("other.1"), &doc, &study, loaded),
            ready("ct")
        );
    }

    #[test]
    fn points_go_to_a_series_of_their_frame_of_reference() {
        let doc = report(&[]);
        let point = LinkTarget::World {
            frame_of_reference_uid: "for".into(),
            graphic_type: "POINT".into(),
            points: vec![Vec3::new(0.0, 0.0, 40.0)],
        };
        let loaded =
            |l: Lookup<'_>| (l == Lookup::FrameOfReference("for")).then(|| "ct".to_owned());
        let study = StudySeries::default();
        assert_eq!(link_state(&point, &doc, &study, loaded), ready("ct"));
        assert_eq!(
            link_state(&point, &doc, &study, |_| None),
            LinkState::NotFound
        );
    }

    #[test]
    fn segment_link_is_ready_with_its_seg_series() {
        let study = study(&["ct"], &["seg"]);
        let doc = report(&[("seg", "seg.1"), ("ct", "ct.20"), ("other", "other.1")]);
        let segment = |sop: &str| LinkTarget::Segment {
            sop_instance_uid: sop.into(),
            segment: 1,
        };
        // Segments are not looked up among the loaded images.
        let images = |l: Lookup<'_>| matches!(l, Lookup::Instance(_)).then(|| "ct".to_owned());
        assert_eq!(
            link_state(&segment("seg.1"), &doc, &study, images),
            ready("seg")
        );
        // Neither a SEG named as an image series, nor the reverse.
        assert_eq!(
            link_state(&segment("ct.20"), &doc, &study, |_| None),
            LinkState::OutsideStudy
        );
        assert_eq!(
            link_state(&image("seg.1"), &doc, &study, |_| None),
            LinkState::OutsideStudy
        );
        assert_eq!(
            link_state(&segment("other.1"), &doc, &study, images),
            LinkState::OutsideStudy
        );
        assert_eq!(
            link_state(&segment("none.1"), &doc, &study, |_| None),
            LinkState::NotFound
        );
        // A segmentation already loaded from that instance: the series under it.
        let layers =
            |l: Lookup<'_>| (l == Lookup::Segmentation("other.1")).then(|| "ct".to_owned());
        assert_eq!(
            link_state(&segment("other.1"), &doc, &study, layers),
            ready("ct")
        );
    }

    /// Axial 4×4 image `sop` at height `z`, 1 mm pixels, with `frames` frames.
    fn instance(sop: &str, frames: u32, z: f64) -> oxideviewer_core::study::InstanceMeta {
        use oxideviewer_core::json::DicomJson;
        let v = serde_json::json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": [sop]},
            "00280008": {"vr": "IS", "Value": [frames]},
            "00280010": {"vr": "US", "Value": [4]},
            "00280011": {"vr": "US", "Value": [4]},
            "00280100": {"vr": "US", "Value": [16]},
            "00200032": {"vr": "DS", "Value": [0, 0, z]},
            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
            "00280030": {"vr": "DS", "Value": [1, 1]}
        });
        oxideviewer_core::study::InstanceMeta::from_json(&DicomJson::from_value(v).unwrap())
            .unwrap()
    }

    #[test]
    fn slice_of_an_instance_and_frame() {
        let instance = |sop: &str, frames: u32| instance(sop, frames, 0.0);
        let stack =
            ImageStack::from_series(vec![instance("a", 1), instance("b", 3), instance("c", 1)]);
        assert_eq!(slice_of(&stack, "a", &[]), Some(0));
        assert_eq!(slice_of(&stack, "b", &[]), Some(1));
        assert_eq!(slice_of(&stack, "b", &[3, 1]), Some(3));
        assert_eq!(slice_of(&stack, "c", &[]), Some(4));
        assert_eq!(slice_of(&stack, "b", &[7]), Some(1), "unknown frame: first");
        assert_eq!(slice_of(&stack, "z", &[]), None);
    }

    #[test]
    fn points_show_the_nearest_parallel_slice() {
        let stack = ImageStack::from_series(
            (0..5)
                .map(|k| instance(&k.to_string(), 1, 2.0 * f64::from(k)))
                .collect(),
        );
        let points = [Vec3::new(1.0, 1.0, 4.4), Vec3::new(3.0, 1.0, 6.0)];
        assert_eq!(world_slice(&stack, &points), Some(3), "centroid at z = 5.2");
        assert_eq!(world_slice(&stack, &[]), None);
    }

    #[test]
    fn regions_are_placed_in_patient_space() {
        let stack = ImageStack::from_series(vec![instance("a", 1, 10.0)]);
        let region = Region {
            graphic_type: "POLYLINE".into(),
            points: vec![(0.5, 0.5), (2.5, 0.5)],
        };
        let outline = image_outline(&region, stack.meta(0).plane.as_ref());
        // Pixel centres: (0.5, 0.5) is the centre of the first pixel.
        assert_eq!(
            outline,
            Outline::Open(vec![Vec3::new(0.0, 0.0, 10.0), Vec3::new(2.0, 0.0, 10.0)])
        );
    }

    #[test]
    fn slide_regions_are_centred_in_base_pixels() {
        assert_eq!(
            slide_centre(&[(10.0, 20.0), (30.0, 40.0)], (4.0, 4.0)),
            Some((80.0, 120.0))
        );
        assert_eq!(slide_centre(&[], (1.0, 1.0)), None);
    }

    fn image_item(sop: &str, frames: &[u32], segment: Option<u16>) -> ContentItem {
        ContentItem::new(
            Relationship::Contains,
            Code::new("X", "99TEST", "Image"),
            ContentValue::Image(ImageRef {
                sop_class_uid: String::new(),
                sop_instance_uid: sop.into(),
                frames: frames.to_vec(),
                segment,
                presentation: None,
            }),
        )
    }

    fn with_content(mut doc: SrDocument, items: Vec<ContentItem>) -> SrDocument {
        // Nested one level down, as a TID 1500 group holds its references.
        let group = ContentItem::container(
            Relationship::Contains,
            Code::new("G", "99TEST", "Group"),
            items,
        );
        doc.root.children = vec![group];
        doc
    }

    #[test]
    fn a_report_on_segments_loads_their_seg_before_any_image() {
        let study = StudySeries {
            images: vec!["ct".into()],
            segmentations: vec!["seg".into()],
        };
        let doc = with_content(
            report(&[("ct", "ct.1"), ("seg", "seg.1"), ("other", "other.1")]),
            vec![
                image_item("ct.1", &[], None),
                image_item("other.1", &[], Some(1)),
                image_item("seg.1", &[], Some(2)),
            ],
        );
        assert_eq!(
            report_follow(&doc, &study),
            Some(ReportFollow::Segmentation {
                series_uid: "seg".into(),
                sop_uid: "seg.1".into(),
            }),
            "the first segment reference of a SEG series of the study"
        );
    }

    #[test]
    fn a_report_on_images_shows_the_first_one() {
        let study = StudySeries {
            images: vec!["ct".into(), "mr".into()],
            segmentations: vec!["seg".into()],
        };
        let doc = with_content(
            report(&[("mr", "mr.4"), ("ct", "ct.2"), ("seg", "seg.1")]),
            vec![
                image_item("ct.2", &[3], None),
                image_item("mr.4", &[], None),
            ],
        );
        assert_eq!(
            report_follow(&doc, &study),
            Some(ReportFollow::Images {
                series_uid: "ct".into(),
                image: Some(("ct.2".into(), vec![3])),
            })
        );
    }

    #[test]
    fn without_references_in_its_content_the_evidence_decides() {
        let study = StudySeries {
            images: vec!["ct".into()],
            segmentations: vec!["seg".into()],
        };
        // A SEG of the evidence first, then an image series.
        let doc = report(&[("ct", "ct.1"), ("seg", "seg.1")]);
        assert_eq!(
            report_follow(&doc, &study),
            Some(ReportFollow::Segmentation {
                series_uid: "seg".into(),
                sop_uid: "seg.1".into(),
            })
        );
        let doc = report(&[("elsewhere", "x.1"), ("ct", "ct.1")]);
        assert_eq!(
            report_follow(&doc, &study),
            Some(ReportFollow::Images {
                series_uid: "ct".into(),
                image: None,
            })
        );
        assert_eq!(
            report_follow(&report(&[("elsewhere", "x.1")]), &study),
            None
        );
    }
}
