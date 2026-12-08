//! Marks of the 3D cell over its image (spec « vrt-rt-seg-dose » §7, Décision 15): one SVG
//! layer (`vrt-marks`) above the canvas, made of groups. The RT structures' (`vrt-rt-marks`):
//! the points (`POINT` structures: an isocentre) of the structure sets drawn on the CT as a
//! cross of 14 CSS px with their name, and their open contours as polylines, in the colour of
//! their structure, projected by the cell's camera (`Camera3D::project`) without any depth
//! test — a mark hidden behind bone stays a useful landmark. Never the mark of a hidden
//! structure (its eye), nor of a structure outside the frame of reference, nor outside the
//! crop: a point there is left out, a polyline is cut at the crop (`CropBox::clip_segment`);
//! `F` hides them with the surfaces (`visible`). What the layer draws goes back to the cell
//! (`drawn`: `data-vrt-marks`, `data-vrt-beams`).
//!
//! The beams of the plans of the CT's frame of reference (`vrt-plan-marks`, spec « vrt-rtplan »
//! §6, §10): the lines of each beam of the cell's `PlanScene3d` in patient space
//! (`beam_lines`: `field_drawing` of each of its fields, the fan of an arc), one group per part
//! and field, projected by the camera (`project_beams`: clipped at the near plane, cut at the
//! depth of the isocentre, the deeper part dashed), in the beam's colour, its name where its
//! axis enters the CT's box, and a cross on each isocentre. Neither the crop nor `F` touches
//! them (they are not objects of the volume); the plan's eye and the beam's eye do. A rotation
//! changes the `d` of the paths (a `Memo` of the projection), never the tree, which follows
//! the scene.
//!
//! The MPR planes of the CT shown in other cells (« MPR + 3D », BF-04 task 8; `vrt-mpr-planes`):
//! where each cuts the volume's box (`mpr::plane_box_polygon`, computed by the workspace,
//! `mpr_orientations::plane_outlines`), a polygon in the colour of its plane
//! (`vrt-mpr-plane-<plane>`), projected by the camera without depth test; it follows the
//! crosshair, a rotation being dragged and the camera. Not cut by the crop.
//!
//! An electron beam draws its field (applicator ∩ insert, `rtplan::electron_field`) in the
//! isocentre plane and approximate divergent edges, dashed (`vrt-beam-edge electron`), never
//! its jaws. A scanned ion beam draws its axis and the convex envelope of all its spots in the
//! isocentre plane (`vrt-ion-envelope`, `vrt::beams::envelope_drawing`); a passive one its axis.
//!
//! In a beam's-eye view (`PlanScene3d::bev`) no beam is drawn as lines; its field is (`vrt-bev`,
//! `bev_overlay`: aperture, each layer of a dual-layer MLC thin (`vrt-bev-layer`, `data-layer`),
//! jaws — for an electron beam its applicator (`vrt-bev-applicator`) and its insert
//! (`vrt-bev-insert`) instead, no jaws; for a photon beam with an applicator (a cone) the jaws
//! dashed and the applicator, the aperture cut by it —, the collimator's graticule, in the isocentre plane, which is
//! the image plane of that perspective camera), and the marks of the RT structures are cut at
//! the camera's near plane (`Camera3D::clip_near`). An ion beam's view draws, instead of a
//! field, the spots of its shown energy layer (`vrt-spots`): one circle each (`vrt-spot`,
//! `data-weight` as written, radius ∝ √ of the weight over the beam's largest, in the colour of
//! the layer's energy), rebuilt all at once when the layer or the camera changes (no signal per
//! spot); beyond `plans::MAX_SPOT_CIRCLES` spots their density on a grid (`vrt-spot-density`:
//! one path per level, `plans::density_grid`).
//!
//! With `?debug=1`, `data-bev-spots-ms` on the layer says how long the last update of those spots
//! took (`data-bev-spots-layer` its layer, from 0, `data-bev-spots-updates` how many were timed,
//! `data-build` `debug` or `release`):
//! from the start of the work of this layer (the view's group rebuilt for another layer, or the
//! spots projected again) until the new circles or density paths are in the document, laid out
//! (style and layout forced), measured in a task run once the reactive updates are done, before
//! the 3D image is drawn at the next animation frame (`plans::density_grid` of the layer, computed
//! with the cell's scene before, and the browser's paint, after, are not in it).

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::rtstruct::{RoiStatus, StructureGeometry};
use oxideviewer_core::volume::{MprPlane, Volume};
use oxideviewer_core::vrt::beams::{
    BeamSegment, Part, arc_drawing, drawing as field_lines, envelope_drawing, field_drawing,
    split_at_depth,
};
use oxideviewer_core::vrt::{Camera3D, CropBox};

use crate::components::crosshair_layer::plane_key;
use crate::components::viewport::{device_pixel_ratio, now_ms};
use crate::i18n::tr;
use crate::plans::{Beam3d, BevTarget, PlanScene3d, SpotDrawing};
use crate::rtstruct::StructureSet;
use crate::vrt::{VrtVolume, is_bev_of};

/// Half the length of a cross's arms, in CSS pixels (as the crosshair's).
pub const CROSS_ARM_PX: f64 = 14.0;
/// Offset of a point's name from its cross, in CSS pixels.
const LABEL_OFFSET_PX: f64 = 6.0;

/// Path of a cross: arms of `CROSS_ARM_PX` CSS px about `(x, y)`.
pub fn cross_arms(x: f64, y: f64) -> String {
    format!(
        "M{:.1} {:.1}H{:.1}M{:.1} {:.1}V{:.1}",
        x - CROSS_ARM_PX,
        y,
        x + CROSS_ARM_PX,
        x,
        y - CROSS_ARM_PX,
        y + CROSS_ARM_PX
    )
}

/// What the layer draws, by group (the cell's attributes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MarksDrawn {
    /// Marks of the RT structures (`data-vrt-marks`): points and open contours drawn.
    pub rt: usize,
    /// Beams of the plans drawn (`data-vrt-beams`).
    pub beams: usize,
}

/// A mark of an RT structure, in CSS pixels of the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct RtMark {
    /// SOP Instance UID of its structure set.
    pub set: String,
    pub roi: i32,
    pub name: String,
    pub rgb: [u8; 3],
    pub shape: MarkShape,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MarkShape {
    /// A point of a `POINT` structure.
    Point((f64, f64)),
    /// An open contour: the pieces of its polyline within the crop.
    Line(Vec<Vec<(f64, f64)>>),
}

/// A structure set as the marks read it: its SOP Instance UID, geometry and hidden structures.
pub struct MarkSource<'a> {
    pub sop: &'a str,
    pub geometry: &'a StructureGeometry,
    pub hidden: &'a BTreeSet<i32>,
}

/// The structures of `geometry` that draw marks, by ROI Number: those drawn in 2D
/// (`RoiStatus::Shown`) with a point or an open contour, eye open or not.
pub fn mark_rois(geometry: &StructureGeometry) -> impl Iterator<Item = i32> + '_ {
    geometry
        .rois
        .iter()
        .filter(|roi| {
            roi.status == RoiStatus::Shown && (!roi.points.is_empty() || !roi.lines.is_empty())
        })
        .map(|roi| roi.number)
}

/// Cuts a segment to what a camera may draw of it (`Camera3D::clip_near`: in front of a
/// perspective camera's near plane), oriented as the segment; `None` when nothing is.
pub type NearClip<'a> = &'a dyn Fn(Vec3, Vec3) -> Option<(Vec3, Vec3)>;

/// The pieces of the polyline `points` within the box drawn of `volume` (`crop` clamped to its
/// footprint) and in front of the camera's near plane (`near`), in order: a vertex out of them
/// breaks the polyline, a segment crossing a face or the near plane is cut there.
fn clipped_pieces(
    points: &[Vec3],
    volume: &Volume,
    crop: &CropBox,
    near: NearClip<'_>,
) -> Vec<Vec<Vec3>> {
    let mut pieces: Vec<Vec<Vec3>> = Vec::new();
    // The last piece ends at the previous vertex, uncut.
    let mut open = false;
    for pair in points.windows(2) {
        match crop
            .clip_segment(volume, pair[0], pair[1])
            .and_then(|(a, b)| near(a, b))
        {
            Some((a, b)) => {
                match pieces.last_mut() {
                    Some(piece) if open && a == pair[0] => piece.push(b),
                    _ => pieces.push(vec![a, b]),
                }
                open = b == pair[1];
            }
            None => open = false,
        }
    }
    pieces
}

/// The marks of the structure sets `sources` drawn on the CT of `volume` (in their order,
/// structures in the file's): every point of a shown structure (`RoiStatus::Shown`, eye open)
/// within the crop and in front of the near plane (`near`: in a beam's-eye view, nothing
/// behind or at the source), and every open contour of one cut to both, through `project`
/// (patient point → CSS pixels, `None` when it does not land on the image plane: such a point
/// is left out, such a vertex breaks its polyline). Closed contours are surfaces, not marks.
pub fn rt_marks(
    sources: &[MarkSource<'_>],
    volume: &Volume,
    crop: &CropBox,
    near: NearClip<'_>,
    project: &dyn Fn(Vec3) -> Option<(f64, f64)>,
) -> Vec<RtMark> {
    let mut marks = Vec::new();
    for source in sources {
        let rois =
            source.geometry.rois.iter().filter(|roi| {
                roi.status == RoiStatus::Shown && !source.hidden.contains(&roi.number)
            });
        for roi in rois {
            let mark = |shape: MarkShape| RtMark {
                set: source.sop.to_owned(),
                roi: roi.number,
                name: roi.name.clone(),
                rgb: roi.color,
                shape,
            };
            for &p in &roi.points {
                let drawn = crop.contains(volume, p) && near(p, p).is_some();
                if let Some(at) = drawn.then(|| project(p)).flatten() {
                    marks.push(mark(MarkShape::Point(at)));
                }
            }
            for line in &roi.lines {
                let mut pieces: Vec<Vec<(f64, f64)>> = Vec::new();
                for piece in clipped_pieces(&line.points, volume, crop, near) {
                    let mut current: Vec<(f64, f64)> = Vec::new();
                    for p in piece {
                        match project(p) {
                            Some(at) => current.push(at),
                            None if current.len() > 1 => pieces.push(std::mem::take(&mut current)),
                            None => current.clear(),
                        }
                    }
                    if current.len() > 1 {
                        pieces.push(current);
                    }
                }
                if !pieces.is_empty() {
                    marks.push(mark(MarkShape::Line(pieces)));
                }
            }
        }
    }
    marks
}

/// The parts of a field, in drawing order (`field_drawing`; an ion beam's envelope last).
const FIELD_PARTS: [Part; 9] = [
    Part::AxisIn,
    Part::AxisOut,
    Part::Edge,
    Part::ElectronEdge,
    Part::Outline,
    Part::Layer(1),
    Part::Layer(2),
    Part::Jaws,
    Part::IonEnvelope,
];

/// The lines of one part of one field of a beam, or of its fan, in patient space.
#[derive(Debug, Clone, PartialEq)]
pub struct BeamPath {
    pub part: Part,
    /// The control point of its field; `None` for the fan.
    pub field: Option<usize>,
    /// The field of the shown point of an arc (drawn wider).
    pub current: bool,
    pub segments: Vec<BeamSegment>,
    /// The isocentre whose depth cuts it (`split_at_depth`).
    pub isocenter: Vec3,
}

/// What a beam of a 3D cell draws, in patient space (`beam_lines`), and what its group says.
#[derive(Debug, Clone, PartialEq)]
pub struct BeamLines {
    /// SOP Instance UID of its plan.
    pub plan: String,
    pub number: Option<i32>,
    pub name: String,
    pub color: &'static str,
    pub selected: bool,
    /// The control point shown.
    pub point: usize,
    pub arc: bool,
    /// Its source at the shown point.
    pub source: Vec3,
    /// Reach of the shown field's axis and edges (mm from the source).
    pub reach_mm: f64,
    /// Corners of the shown field's rectangle in the isocentre plane, when it has an aperture.
    pub corners: Option<[Vec3; 4]>,
    /// Area of the shown field's aperture (mm²), when it has one.
    pub aperture_area: Option<f64>,
    /// Vertices of the shown field's outlines.
    pub outline_vertices: usize,
    /// Vertices of the envelope of a scanned ion beam's spots (0 for any other beam).
    pub envelope_vertices: usize,
    /// The energy layer shown of an ion beam with layers.
    pub layer: Option<usize>,
    /// Axes of the fan of an arc (0 for a static beam).
    pub fan: usize,
    /// Where its name goes: where the shown field's axis enters the CT's box.
    pub label_at: Vec3,
    /// Its parts, by field then part (`FIELD_PARTS`), then the fan's spokes and trajectory;
    /// only the parts it has.
    pub paths: Vec<BeamPath>,
}

/// The lines of `beam` on the CT of `volume` (spec « vrt-rtplan » §6): for each of its fields,
/// the parts of `field_drawing` (axis, edges, outlines, jaws; the axis alone without
/// aperture; for a scanned ion beam its axis and the envelope of its spots,
/// `envelope_drawing`), then the fan of an arc (`arc_drawing`: spokes, then the source's
/// trajectory), cut at the depth of the isocentre of the shown point.
pub fn beam_lines(beam: &Beam3d, volume: &Volume) -> BeamLines {
    let mut paths = Vec::new();
    let mut shown = None;
    for (k, frame, field) in &beam.fields {
        let field = field.as_ref().ok();
        let drawing = if beam.envelope.is_empty() {
            field_lines(frame, field, volume)
        } else {
            envelope_drawing(frame, &beam.envelope, volume)
        };
        let aperture = field.map(|f| f.aperture());
        for part in FIELD_PARTS {
            let segments: Vec<BeamSegment> = drawing
                .segments
                .iter()
                .filter(|s| s.part == part)
                .copied()
                .collect();
            if !segments.is_empty() {
                paths.push(BeamPath {
                    part,
                    field: Some(*k),
                    current: beam.arc && *k == beam.point,
                    segments,
                    isocenter: frame.isocenter,
                });
            }
        }
        if *k == beam.point && shown.is_none() {
            shown = Some((drawing, aperture));
        }
    }
    let fan = arc_drawing(&beam.fan);
    for part in [Part::Spoke, Part::Trajectory] {
        let segments: Vec<BeamSegment> = fan.iter().filter(|s| s.part == part).copied().collect();
        if !segments.is_empty() {
            paths.push(BeamPath {
                part,
                field: None,
                current: false,
                segments,
                isocenter: beam.frame.isocenter,
            });
        }
    }
    // The shown point always has its field (`scene_3d`); else its axis alone.
    let (drawing, aperture) =
        shown.unwrap_or_else(|| (field_drawing(&beam.frame, None, volume), None));
    BeamLines {
        plan: beam.plan.clone(),
        number: beam.number,
        name: beam.name.clone(),
        color: beam.color,
        selected: beam.selected,
        point: beam.point,
        arc: beam.arc,
        source: beam.frame.source,
        reach_mm: drawing.reach_mm,
        corners: aperture.map(|_| drawing.corners),
        aperture_area: aperture.map(|a| a.area_mm2),
        outline_vertices: aperture.map_or(0, |a| a.outlines.iter().map(Vec::len).sum()),
        envelope_vertices: beam.envelope.len(),
        layer: beam.layer,
        fan: beam.fan.len(),
        label_at: drawing.label_at,
        paths,
    }
}

/// The `d` of a path being written: its pieces, joined where one starts at the end of the last.
#[derive(Default)]
struct PathText {
    d: String,
    end: Option<(f64, f64)>,
}

impl PathText {
    fn push(&mut self, a: (f64, f64), b: (f64, f64)) {
        if self.end != Some(a) {
            let _ = write!(self.d, "M{:.1} {:.1}", a.0, a.1);
        }
        let _ = write!(self.d, "L{:.1} {:.1}", b.0, b.1);
        self.end = Some(b);
    }
}

/// Where `p` lands on the canvas in CSS pixels (`size` in device pixels, `dpr` device pixels
/// per CSS pixel); `None` when it does not (behind a perspective camera's eye).
fn css_point(camera: &Camera3D, p: Vec3, size: (f64, f64), dpr: f64) -> Option<(f64, f64)> {
    let (x, y, _) = camera.project(p, size);
    (x.is_finite() && y.is_finite()).then(|| (x / dpr, y / dpr))
}

/// The `d` (CSS pixels) of the part of `path` in front of the plane of its isocentre seen by
/// `camera`, and of the part deeper than it by more than 0.5 mm (`split_at_depth`): each
/// segment clipped at the near plane first (`Camera3D::clip_near`, nothing in orthographic);
/// a piece whose end does not project is left out.
pub fn path_d(path: &BeamPath, camera: &Camera3D, size: (f64, f64), dpr: f64) -> (String, String) {
    let depth = camera.project(path.isocenter, size).2;
    let (mut front, mut behind) = (PathText::default(), PathText::default());
    for s in &path.segments {
        let Some((a, b)) = camera.clip_near(s.a, s.b) else {
            continue;
        };
        let clipped = BeamSegment { a, b, part: s.part };
        let (near, deep) = split_at_depth(camera, &clipped, depth, size);
        for (piece, text) in [(near, &mut front), (deep, &mut behind)] {
            if let Some(piece) = piece
                && let (Some(a), Some(b)) = (
                    css_point(camera, piece.a, size, dpr),
                    css_point(camera, piece.b, size, dpr),
                )
            {
                text.push(a, b);
            }
        }
    }
    (front.d, behind.d)
}

/// A beam's lines seen by the camera: `(front, behind)` per path, and where its name goes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BeamProjection {
    pub paths: Vec<(String, String)>,
    pub label: Option<(f64, f64)>,
}

/// The beams and isocentres of a 3D cell seen by its camera (CSS pixels).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BeamsProjected {
    pub beams: Vec<BeamProjection>,
    pub isocenters: Vec<Option<(f64, f64)>>,
}

/// `beams` and `isocenters` projected by `camera` (`path_d`, labels and crosses where their
/// point lands; the label of a beam at the entry of its axis, the isocentre's cross on it).
pub fn project_beams(
    beams: &[BeamLines],
    isocenters: &[(Vec3, String)],
    camera: &Camera3D,
    size: (f64, f64),
    dpr: f64,
) -> BeamsProjected {
    BeamsProjected {
        beams: beams
            .iter()
            .map(|b| BeamProjection {
                paths: b
                    .paths
                    .iter()
                    .map(|p| path_d(p, camera, size, dpr))
                    .collect(),
                label: css_point(camera, b.label_at, size, dpr),
            })
            .collect(),
        isocenters: isocenters
            .iter()
            .map(|(p, _)| css_point(camera, *p, size, dpr))
            .collect(),
    }
}

/// Step of the graticule of a beam's-eye view (mm at the isocentre); every `GRATICULE_MAJOR`th
/// tick is longer.
const GRATICULE_STEP_MM: f64 = 10.0;
const GRATICULE_MAJOR: i64 = 5;
/// Half lengths of its ticks, CSS pixels.
const TICK_PX: f64 = 3.0;
const MAJOR_TICK_PX: f64 = 6.0;
/// Its axes reach this fraction of the view's half width (`BevTarget::half_mm`): their ends
/// and names stay in the view.
const GRATICULE_REACH: f64 = 0.9;

/// Closed polygons in CSS pixels.
pub type Polygons = Vec<Vec<(f64, f64)>>;

/// What a beam's-eye view draws over the image (group `vrt-bev`, spec « vrt-rtplan » §6, §10),
/// in CSS pixels: the beam looked from is not drawn as lines (its axis is a point, its edges
/// go through the eye), its field is, in the isocentre plane — the image plane of the view,
/// whose projection is exact (a similarity).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BevOverlay {
    /// The aperture's outlines (`Aperture::outlines`; an electron field's), one polygon each;
    /// none without aperture.
    pub aperture: Vec<Vec<(f64, f64)>>,
    /// The opening of the applicator that shapes the field (`Field::applicator`: an electron
    /// beam's, or a photon beam's cone).
    pub applicator: Option<Vec<(f64, f64)>>,
    /// The outlines of an electron beam's blocks: its APERTURE blocks (the insert), then its
    /// SHIELDING blocks.
    pub inserts: Polygons,
    pub shielding: Polygons,
    /// Each layer of a dual-layer MLC (`Aperture::layers`): its number and its outlines.
    pub layers: Vec<(u8, Polygons)>,
    /// The jaws' rectangle (`Aperture::rect` when it is the jaws'), corners (X1, Y1), (X2, Y1),
    /// (X2, Y2), (X1, Y2).
    pub jaws: Option<Vec<(f64, f64)>>,
    /// `d` of the graticule: the collimator's X and Y axes through the isocentre (turned by its
    /// angle on the screen), ticks every 10 mm, longer every 50 mm.
    pub graticule: String,
    /// The positive ends of the X and Y axes (their names « X2 », « Y2 »).
    pub x2: Option<(f64, f64)>,
    pub y2: Option<(f64, f64)>,
    /// The isocentre (a cross at the centre).
    pub centre: Option<(f64, f64)>,
    /// The spots of an ion beam's shown layer drawn as circles: centre and radius (CSS
    /// pixels), and the weight as written (`data-weight`); a spot that does not land on the
    /// canvas is left out.
    pub spots: Vec<SpotCircle>,
    /// `d` of each level of the density grid of a dense layer (`plans::DensityGrid::levels`),
    /// from the lowest.
    pub density: Vec<String>,
}

/// A spot of an ion beam's beam's-eye view, in CSS pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct SpotCircle {
    pub x: f64,
    pub y: f64,
    pub r: f64,
    pub weight: String,
}

/// Radius of the circle of a beam's heaviest spot, and of the lightest drawn (CSS pixels).
pub const SPOT_RADIUS_PX: f64 = 5.0;
pub const MIN_SPOT_RADIUS_PX: f64 = 1.0;

/// `target`'s field seen by `camera` (its beam's-eye view, `size` in device pixels, `dpr`
/// device pixels per CSS pixel): `BevOverlay`. A vertex that does not land on the canvas
/// (`None` from the projection) leaves its polygon out.
pub fn bev_overlay(
    target: &BevTarget,
    camera: &Camera3D,
    size: (f64, f64),
    dpr: f64,
) -> BevOverlay {
    let frame = &target.frame;
    let (iso, x, y) = (frame.isocenter, frame.axes.x, frame.axes.y);
    let at = |u: f64, w: f64| css_point(camera, iso + x.scale(u) + y.scale(w), size, dpr);
    let polygon = |vertices: &[[f64; 2]]| -> Option<Vec<(f64, f64)>> {
        vertices.iter().map(|&[u, w]| at(u, w)).collect()
    };
    let aperture = target.field.as_ref().map(|f| f.aperture());
    let electron = target.field.as_ref().and_then(|f| f.electron());
    let polygons =
        |rings: &[Vec<[f64; 2]>]| -> Polygons { rings.iter().filter_map(|o| polygon(o)).collect() };
    let outlines = aperture
        .map(|a| a.outlines.iter().filter_map(|o| polygon(o)).collect())
        .unwrap_or_default();
    let layers = aperture
        .map(|a| {
            a.layers
                .iter()
                .map(|l| {
                    (
                        l.layer,
                        l.outlines.iter().filter_map(|o| polygon(o)).collect(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let jaws = aperture.filter(|a| a.jaws).and_then(|a| {
        let [x1, x2, y1, y2] = a.rect;
        polygon(&[[x1, y1], [x2, y1], [x2, y2], [x1, y2]])
    });
    let half = if target.half_mm.is_finite() && target.half_mm > 0.0 {
        target.half_mm
    } else {
        oxideviewer_core::vrt::BEV_MIN_HALF_MM
    };
    let reach = half * GRATICULE_REACH;
    // mm in the isocentre plane per CSS pixel.
    let mm_per_px = dpr / camera.scale;
    let mut graticule = PathText::default();
    if mm_per_px.is_finite() && mm_per_px > 0.0 {
        let ticks = (reach / GRATICULE_STEP_MM).floor() as i64;
        for (axis, across) in [(x, y), (y, x)] {
            let point = |along: f64, side: f64| {
                css_point(
                    camera,
                    iso + axis.scale(along) + across.scale(side),
                    size,
                    dpr,
                )
            };
            if let (Some(a), Some(b)) = (point(-reach, 0.0), point(reach, 0.0)) {
                graticule.push(a, b);
            }
            for k in (-ticks..=ticks).filter(|&k| k != 0) {
                let half_px = if k % GRATICULE_MAJOR == 0 {
                    MAJOR_TICK_PX
                } else {
                    TICK_PX
                };
                let along = k as f64 * GRATICULE_STEP_MM;
                let side = half_px * mm_per_px;
                if let (Some(a), Some(b)) = (point(along, -side), point(along, side)) {
                    graticule.push(a, b);
                }
            }
        }
    }
    // An ion beam's spots, in the gantry's X and Y (they do not turn with the collimator):
    // `vrt::project_spots`.
    let (gx, gy) = (frame.axes.gantry_x, frame.axes.gantry_y);
    let gantry = |u: f64, w: f64| css_point(camera, iso + gx.scale(u) + gy.scale(w), size, dpr);
    let (mut spots, mut density) = (Vec::new(), Vec::new());
    match target.ion.as_ref().map(|i| &i.spots) {
        Some(SpotDrawing::Circles(marks)) => {
            spots = marks
                .iter()
                .filter_map(|m| {
                    let (x, y) = gantry(m.x, m.y)?;
                    Some(SpotCircle {
                        x,
                        y,
                        r: (SPOT_RADIUS_PX * m.radius).max(MIN_SPOT_RADIUS_PX),
                        weight: m.weight.to_string(),
                    })
                })
                .collect();
        }
        Some(SpotDrawing::Density(grid)) => {
            let c = grid.cell_mm;
            density = grid
                .levels
                .iter()
                .map(|cells| {
                    let squares: Polygons = cells
                        .iter()
                        .filter_map(|&[i, j]| {
                            let (u, w) = (i as f64 * c, j as f64 * c);
                            [(u, w), (u + c, w), (u + c, w + c), (u, w + c)]
                                .into_iter()
                                .map(|(u, w)| gantry(u, w))
                                .collect()
                        })
                        .collect();
                    polygons_d(&squares)
                })
                .collect();
        }
        None => {}
    }
    BevOverlay {
        aperture: outlines,
        applicator: target
            .field
            .as_ref()
            .and_then(|f| f.applicator())
            .and_then(polygon),
        inserts: electron.map(|e| polygons(&e.inserts)).unwrap_or_default(),
        shielding: electron.map(|e| polygons(&e.shielding)).unwrap_or_default(),
        layers,
        jaws,
        graticule: graticule.d,
        x2: at(reach, 0.0),
        y2: at(0.0, reach),
        centre: at(0.0, 0.0),
        spots,
        density,
    }
}

/// `d` of closed polygons (CSS pixels).
fn polygons_d(polygons: &[Vec<(f64, f64)>]) -> String {
    let mut d = String::new();
    for polygon in polygons.iter().filter(|p| p.len() > 1) {
        for (i, (x, y)) in polygon.iter().enumerate() {
            let _ = write!(d, "{}{x:.1} {y:.1}", if i == 0 { "M" } else { "L" });
        }
        d.push('Z');
    }
    d
}

/// A coordinate in mm for the attributes, to 0.1 mm (never `-0.0`).
fn mm_attr(v: f64) -> String {
    let text = format!("{v:.1}");
    if text == "-0.0" { "0.0".into() } else { text }
}

/// A patient point as `x,y,z` (`mm_attr`).
fn point_attr(p: Vec3) -> String {
    format!("{},{},{}", mm_attr(p.x), mm_attr(p.y), mm_attr(p.z))
}

/// Test id and classes of the group of a part.
fn part_class(path: &BeamPath) -> (&'static str, String) {
    let (testid, class) = match path.part {
        Part::AxisIn => ("vrt-beam-axis", "vrt-beam-axis in"),
        Part::AxisOut => ("vrt-beam-axis", "vrt-beam-axis out"),
        Part::Edge => ("vrt-beam-edge", "vrt-beam-edge"),
        Part::ElectronEdge => ("vrt-beam-edge", "vrt-beam-edge electron"),
        Part::Outline => ("vrt-beam-aperture", "vrt-beam-aperture"),
        Part::Layer(_) => ("vrt-beam-layer", "vrt-beam-layer"),
        Part::Jaws => ("vrt-beam-jaws", "vrt-beam-jaws"),
        Part::IonEnvelope => ("vrt-ion-envelope", "vrt-ion-envelope"),
        Part::Spoke => ("vrt-beam-fan", "vrt-beam-fan spoke"),
        Part::Trajectory => ("vrt-beam-fan", "vrt-beam-fan trajectory"),
    };
    let class = if path.current {
        format!("{class} current")
    } else {
        class.to_owned()
    };
    (testid, class)
}

/// The SVG of beam `index` of the cell: one group per part (`data-segments`: its 3D
/// segments), each holding the path in front of the isocentre's plane and the deeper one
/// (`behind`), whose `d` follow `projected`; its name, which chooses it when clicked.
fn beam_view(
    index: usize,
    beam: BeamLines,
    projected: Memo<BeamsProjected>,
    on_select_beam: Callback<(String, Option<i32>)>,
    on_beam_view: Callback<(String, Option<i32>)>,
) -> impl IntoView {
    let d = move |path: usize, behind: bool| {
        move || {
            projected.with(|p| {
                p.beams
                    .get(index)
                    .and_then(|b| b.paths.get(path))
                    .map(|(front, deep)| if behind { deep.clone() } else { front.clone() })
                    .unwrap_or_default()
            })
        }
    };
    let parts = beam
        .paths
        .iter()
        .enumerate()
        .map(|(j, path)| {
            let (testid, class) = part_class(path);
            view! {
                <g
                    class=class
                    data-testid=testid
                    data-field=path.field.map(|k| k.to_string())
                    data-layer=match path.part {
                        Part::Layer(n) => Some(n.to_string()),
                        _ => None,
                    }
                    data-segments=path.segments.len()
                    stroke=beam.color
                >
                    <path d=d(j, false) />
                    <path class="behind" d=d(j, true) />
                </g>
            }
        })
        .collect_view();
    let label = move || projected.with(|p| p.beams.get(index).and_then(|b| b.label));
    let key = (beam.plan.clone(), beam.number);
    let view_key = key.clone();
    let corners = beam.corners.map(|c| {
        c.iter()
            .map(|&p| point_attr(p))
            .collect::<Vec<_>>()
            .join(";")
    });
    let name = beam.name.clone();
    view! {
        <g
            class=if beam.selected { "vrt-beam selected" } else { "vrt-beam" }
            data-testid="vrt-beam"
            data-beam=name
            data-number=beam.number.map(|n| n.to_string())
            data-selected=beam.selected.to_string()
            data-point=beam.point
            data-arc=beam.arc.to_string()
            data-source=point_attr(beam.source)
            data-corners=corners
            data-reach=mm_attr(beam.reach_mm)
            data-aperture-area=beam.aperture_area.map(mm_attr)
            data-outline-vertices=beam.outline_vertices
            data-envelope-vertices=(beam.envelope_vertices > 0).then(|| beam.envelope_vertices.to_string())
            data-layer=beam.layer.map(|l| l.to_string())
            data-fan=beam.fan
        >
            {parts}
            // The tooltip on a group of its own: the label's text is the name alone.
            <g class="vrt-beam-name">
                <title>{move || tr("Cliquer pour choisir ce faisceau dans l'onglet « Plan »")}</title>
                <text
                    class="vrt-beam-label"
                    data-testid="vrt-beam-label"
                    display=move || if label().is_some() { "inline" } else { "none" }
                    x=move || label().map(|(x, _)| format!("{:.1}", x + LABEL_OFFSET_PX))
                    y=move || label().map(|(_, y)| format!("{:.1}", y - LABEL_OFFSET_PX))
                    fill=beam.color
                    on:click=move |ev| {
                        ev.stop_propagation();
                        on_select_beam.run(key.clone());
                    }
                    on:dblclick=move |ev| {
                        ev.stop_propagation();
                        on_beam_view.run(view_key.clone());
                    }
                >
                    {beam.name}
                </text>
            </g>
        </g>
    }
}

/// The SVG of isocentre `index` of the cell: a cross of `CROSS_ARM_PX` and its label
/// (« ISO · plan »), at the point of `projected`.
fn isocenter_view(index: usize, label: String, projected: Memo<BeamsProjected>) -> impl IntoView {
    let at = move || projected.with(|p| p.isocenters.get(index).copied().flatten());
    view! {
        <g
            class="vrt-iso-mark"
            data-testid="vrt-iso-mark"
            display=move || if at().is_some() { "inline" } else { "none" }
            data-x=move || at().map(|(x, _)| format!("{x:.1}"))
            data-y=move || at().map(|(_, y)| format!("{y:.1}"))
        >
            <path d=move || at().map(|(x, y)| cross_arms(x, y)) />
            <text
                x=move || at().map(|(x, _)| format!("{:.1}", x + LABEL_OFFSET_PX))
                y=move || at().map(|(_, y)| format!("{:.1}", y + CROSS_ARM_PX + LABEL_OFFSET_PX))
            >
                {label}
            </text>
        </g>
    }
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn points_attr(points: &[(f64, f64)]) -> String {
    points
        .iter()
        .map(|(x, y)| format!("{x:.1},{y:.1}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The SVG of one mark.
fn mark_view(mark: RtMark) -> AnyView {
    let colour = hex(mark.rgb);
    let label = mark.name.clone();
    match mark.shape {
        MarkShape::Point((x, y)) => view! {
            <g
                class="vrt-mark vrt-mark-point"
                data-testid="vrt-mark"
                data-kind="point"
                data-roi=mark.roi
                data-name=mark.name
                data-x=format!("{x:.1}")
                data-y=format!("{y:.1}")
            >
                <path d=cross_arms(x, y) stroke=colour.clone() />
                <text x=format!("{:.1}", x + LABEL_OFFSET_PX) y=format!("{:.1}", y - LABEL_OFFSET_PX) fill=colour>
                    {label}
                </text>
            </g>
        }
        .into_any(),
        MarkShape::Line(pieces) => view! {
            <g
                class="vrt-mark vrt-mark-line"
                data-testid="vrt-mark"
                data-kind="line"
                data-roi=mark.roi
                data-name=mark.name
                data-pieces=pieces.len()
            >
                {pieces
                    .iter()
                    .map(|piece| view! { <polyline points=points_attr(piece) stroke=colour.clone() /> })
                    .collect_view()}
            </g>
        }
        .into_any(),
    }
}

/// The outlines of `outlines` on the 3D of `series` (their plane and polygon).
pub fn planes_of(
    outlines: Signal<Vec<crate::mpr_orientations::PlaneOutline>>,
    series: &str,
) -> Signal<Vec<(MprPlane, Vec<Vec3>)>> {
    let series = series.to_owned();
    Memo::new(move |_| {
        outlines.with(|list| {
            list.iter()
                .filter(|o| o.base == series)
                .map(|o| (o.plane, o.points.clone()))
                .collect::<Vec<_>>()
        })
    })
    .into()
}

/// The `points` attribute of an MPR plane's outline projected by `camera` on a canvas of
/// `size` device pixels (CSS pixels, `dpr` device pixels each); `None` when a vertex does not
/// project (behind a perspective camera's eye).
pub fn outline_points(
    points: &[Vec3],
    camera: &Camera3D,
    size: (f64, f64),
    dpr: f64,
) -> Option<String> {
    let projected: Option<Vec<(f64, f64)>> = points
        .iter()
        .map(|&p| {
            let (x, y, _) = camera.project(p, size);
            (x.is_finite() && y.is_finite()).then(|| (x / dpr, y / dpr))
        })
        .collect();
    let projected = projected?;
    (projected.len() >= 3).then(|| points_attr(&projected))
}

#[component]
pub fn VrtMarks(
    /// The cell's camera (`None` before its first image).
    camera: Signal<Option<Camera3D>>,
    /// The canvas, in device pixels.
    size: Signal<(u32, u32)>,
    /// The CT's 3D volume, once built.
    volume: Signal<Option<Arc<VrtVolume>>>,
    /// The cell's crop box (`None`: the whole volume).
    crop: Signal<Option<CropBox>>,
    /// The structure sets drawn on the CT, in loading order.
    structure_sets: Signal<Vec<StructureSet>>,
    /// Whether the surfaces are shown (`VrtState::surfaces_visible`): `F` hides the marks with
    /// them (not the beams).
    visible: Signal<bool>,
    /// The beams and isocentres of the shown plans of the CT's frame of reference, and the
    /// cell's beam's-eye view (`Plans::scene_3d`, computed by the workspace).
    plan: Signal<PlanScene3d>,
    /// Called with (plan SOP, beam number) when the name of a beam is clicked.
    on_select_beam: Callback<(String, Option<i32>)>,
    /// Called with (plan SOP, beam number) when the name of a beam is double-clicked.
    on_beam_view: Callback<(String, Option<i32>)>,
    /// The MPR planes of the CT shown in other cells: their plane and their polygon.
    mpr_planes: Signal<Vec<(MprPlane, Vec<Vec3>)>>,
    /// What the layer draws, written for the cell's attributes.
    drawn: RwSignal<MarksDrawn>,
    /// `?debug=1`: time the updates of a beam's-eye view's spots (`data-bev-spots-ms`).
    #[prop(optional)]
    debug: bool,
) -> impl IntoView {
    let svg = NodeRef::<leptos::svg::Svg>::new();
    let spots_timing = SpotsTiming::new(debug, svg);
    // The planes projected, again when the camera, the size or a plane changes.
    let planes = Memo::new(move |_| -> Vec<(MprPlane, String)> {
        let Some(camera) = camera.get() else {
            return Vec::new();
        };
        let (w, h) = size.get();
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let size = (f64::from(w), f64::from(h));
        let dpr = device_pixel_ratio();
        mpr_planes.with(|planes| {
            planes
                .iter()
                .filter_map(|(plane, points)| {
                    Some((*plane, outline_points(points, &camera, size, dpr)?))
                })
                .collect()
        })
    });
    // Projected again when the camera, the size, the crop, a set or an eye changes.
    let rt = Memo::new(move |_| -> Vec<RtMark> {
        if !visible.get() {
            return Vec::new();
        }
        let (Some(camera), Some(volume)) = (camera.get(), volume.get()) else {
            return Vec::new();
        };
        let (w, h) = size.get();
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let crop = crop.get().unwrap_or_else(|| CropBox::full(&volume.volume));
        let dpr = device_pixel_ratio();
        let near = |a: Vec3, b: Vec3| camera.clip_near(a, b);
        let project = |p: Vec3| {
            let (x, y, _) = camera.project(p, (f64::from(w), f64::from(h)));
            (x.is_finite() && y.is_finite()).then(|| (x / dpr, y / dpr))
        };
        structure_sets.with(|sets| {
            let hidden: Vec<BTreeSet<i32>> = sets.iter().map(|s| s.hidden.get()).collect();
            let sources: Vec<MarkSource<'_>> = sets
                .iter()
                .zip(&hidden)
                .map(|(s, hidden)| MarkSource {
                    sop: &s.sop_uid,
                    geometry: &s.geometry,
                    hidden,
                })
                .collect();
            rt_marks(&sources, &volume.volume, &crop, &near, &project)
        })
    });
    // The beams in patient space, again only when the scene or the volume changes (the tree
    // follows them); in a beam's-eye view, none (the view draws its own field).
    let beams = Memo::new(move |_| -> Vec<BeamLines> {
        let Some(volume) = volume.get() else {
            return Vec::new();
        };
        plan.with(|scene| {
            if scene.bev.is_some() {
                return Vec::new();
            }
            scene
                .beams
                .iter()
                .map(|b| beam_lines(b, &volume.volume))
                .collect()
        })
    });
    // The isocentres; in a beam's-eye view, not the one looked at (its graticule crosses there).
    let isocenters = Memo::new(move |_| {
        plan.with(|scene| {
            let looked_at = scene.bev.as_ref().map(|t| t.frame.isocenter);
            scene
                .isocenters
                .iter()
                .filter(|(p, _)| looked_at.is_none_or(|iso| (*p - iso).norm() > 1e-6))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    // The beam's-eye view: its target, what its group shows of it (the tree follows that), and
    // its field projected, once the camera looks from its source (attributes only).
    let bev = Memo::new(move |_| plan.with(|scene| scene.bev.clone()));
    let bev_head = Memo::new(move |_| {
        bev.with(|b| {
            b.as_ref().map(|t| {
                let aperture = t.field.as_ref().map(|f| f.aperture());
                let mlc = aperture.is_some_and(|a| !a.mlc.is_empty());
                let layers: Vec<u8> = aperture
                    .map(|a| a.layers.iter().map(|l| l.layer).collect())
                    .unwrap_or_default();
                let electron = t.field.as_ref().is_some_and(|f| f.electron().is_some());
                let applicator = t.field.as_ref().is_some_and(|f| f.applicator().is_some());
                let ion = t.ion.as_ref().map(|i| IonHead {
                    layer: i.layer,
                    energy: i.energy_mev.map(|e| format!("{e}")),
                    spots: i.spot_count,
                    color: hex(i.color),
                    density: match &i.spots {
                        SpotDrawing::Density(grid) => Some((grid.cell_mm, grid.cells)),
                        SpotDrawing::Circles(_) => None,
                    },
                });
                BevHead {
                    name: t.name.clone(),
                    color: t.color,
                    mlc,
                    layers,
                    electron,
                    applicator,
                    ion,
                }
            })
        })
    });
    let bev_projected = Memo::new(move |_| -> Option<BevOverlay> {
        let camera = camera.get()?;
        let (w, h) = size.get();
        if w == 0 || h == 0 {
            return None;
        }
        bev.with(|t| {
            let t = t.as_ref().filter(|t| is_bev_of(&camera, &t.frame))?;
            if t.ion.is_some() {
                spots_timing.start();
            }
            let size = (f64::from(w), f64::from(h));
            Some(bev_overlay(t, &camera, size, device_pixel_ratio()))
        })
    });
    // Their projection, again when the camera or the size changes: attributes only.
    let projected = Memo::new(move |_| -> BeamsProjected {
        let Some(camera) = camera.get() else {
            return BeamsProjected::default();
        };
        let (w, h) = size.get();
        if w == 0 || h == 0 {
            return BeamsProjected::default();
        }
        let size = (f64::from(w), f64::from(h));
        beams.with(|beams| {
            isocenters.with(|isos| project_beams(beams, isos, &camera, size, device_pixel_ratio()))
        })
    });
    Effect::new(move |_| {
        let counts = (rt.with(Vec::len), beams.with(Vec::len));
        if drawn.with_untracked(|d| (d.rt, d.beams) != counts) {
            drawn.update(|d| (d.rt, d.beams) = counts);
        }
    });
    view! {
        <svg class="vrt-marks-layer" data-testid="vrt-marks" xmlns="http://www.w3.org/2000/svg" node_ref=svg>
            <g class="vrt-rt-marks" data-testid="vrt-rt-marks" data-marks=move || rt.with(Vec::len)>
                {move || rt.get().into_iter().map(mark_view).collect_view()}
            </g>
            <g class="vrt-plan-marks" data-testid="vrt-plan-marks" data-beams=move || beams.with(Vec::len)>
                {move || {
                    beams
                        .get()
                        .into_iter()
                        .enumerate()
                        .map(|(i, beam)| beam_view(i, beam, projected, on_select_beam, on_beam_view))
                        .collect_view()
                }}
                {move || {
                    isocenters
                        .get()
                        .into_iter()
                        .enumerate()
                        .map(|(i, (_, label))| isocenter_view(i, label, projected))
                        .collect_view()
                }}
            </g>
            {move || {
                bev_head.get().map(|head| {
                    if head.ion.is_some() {
                        spots_timing.start();
                    }
                    bev_view(head, bev_projected)
                })
            }}
            <g class="vrt-mpr-planes" data-testid="vrt-mpr-planes">
                {move || {
                    planes
                        .get()
                        .into_iter()
                        .map(|(plane, points)| {
                            let key = plane_key(plane);
                            view! {
                                <polygon
                                    class=format!("vrt-mpr-plane {key}")
                                    data-testid=format!("vrt-mpr-plane-{key}")
                                    points=points
                                />
                            }
                        })
                        .collect_view()
                }}
            </g>
        </svg>
    }
}

/// The timing of the updates of a beam's-eye view's spots (`?debug=1`, `data-bev-spots-ms` on the
/// layer `svg`): `start` notes when the first work of an update began and, once, schedules a task
/// that runs after the reactive updates under way (the spots' tree rebuilt with them), forces the
/// spots' style and layout, and writes how long it took.
#[derive(Clone, Copy)]
struct SpotsTiming {
    debug: bool,
    svg: NodeRef<leptos::svg::Svg>,
    since: StoredValue<Option<f64>>,
    updates: StoredValue<u64>,
}

impl SpotsTiming {
    fn new(debug: bool, svg: NodeRef<leptos::svg::Svg>) -> Self {
        SpotsTiming {
            debug,
            svg,
            since: StoredValue::new(None),
            updates: StoredValue::new(0),
        }
    }

    fn start(self) {
        if !self.debug || self.since.get_value().is_some() {
            return;
        }
        self.since.set_value(Some(now_ms()));
        wasm_bindgen_futures::spawn_local(async move {
            let Some(since) = self.since.try_get_value().flatten() else {
                return;
            };
            self.since.set_value(None);
            let Some(svg) = self.svg.get_untracked() else {
                return;
            };
            let Ok(Some(spots)) = svg.query_selector("[data-testid=\"vrt-spots\"]") else {
                return;
            };
            // Style and layout of the new spots, now rather than at the next frame.
            let _ = spots.get_bounding_client_rect();
            let ms = now_ms() - since;
            let updates = self.updates.get_value() + 1;
            self.updates.set_value(updates);
            let layer = spots.get_attribute("data-layer").unwrap_or_default();
            let _ = svg.set_attribute("data-bev-spots-ms", &format!("{ms:.3}"));
            let _ = svg.set_attribute("data-bev-spots-layer", &layer);
            let _ = svg.set_attribute("data-bev-spots-updates", &updates.to_string());
            let build = if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            };
            let _ = svg.set_attribute("data-build", build);
        });
    }
}

/// What the group of a beam's-eye view is made of (its tree follows it).
#[derive(Debug, Clone, PartialEq)]
struct BevHead {
    name: String,
    color: &'static str,
    /// Whether an MLC shapes the field (the jaws dashed).
    mlc: bool,
    /// The layers of a dual-layer MLC.
    layers: Vec<u8>,
    /// An electron beam: its applicator and insert, no jaws.
    electron: bool,
    /// An applicator shapes the field (an electron beam's, a photon beam's cone: then the
    /// jaws dashed).
    applicator: bool,
    /// An ion beam with layers: its spots, no jaws.
    ion: Option<IonHead>,
}

/// What the group of an ion beam's spots says (its tree follows it).
#[derive(Debug, Clone, PartialEq)]
struct IonHead {
    layer: usize,
    /// The layer's energy (MeV per nucleon), as read.
    energy: Option<String>,
    /// Spots the layer gives.
    spots: usize,
    /// The colour of its energy (`plans::energy_color`).
    color: String,
    /// A dense layer: the side of the grid's cells (mm) and how many are drawn.
    density: Option<(f64, usize)>,
}

/// The SVG of the spots of an ion beam's layer (`vrt-spots`, `data-layer` from 0,
/// `data-energy`, `data-spots`): one circle each (`vrt-spot`, `data-weight`), the whole list
/// rebuilt at once from `projected`; or the density grid of a dense layer
/// (`vrt-spot-density`, `data-cell-mm`, `data-cells`: one path per level, more opaque with
/// the weight).
fn spots_view(head: IonHead, projected: Memo<Option<BevOverlay>>) -> impl IntoView {
    let IonHead {
        layer,
        energy,
        spots,
        color,
        density,
    } = head;
    let drawing = match density {
        Some((cell_mm, cells)) => {
            let fill = color.clone();
            view! {
                <g
                    class="vrt-spot-density"
                    data-testid="vrt-spot-density"
                    data-cell-mm=short_mm(cell_mm)
                    data-cells=cells
                    fill=fill
                >
                    {move || {
                        let levels = projected.with(|p| p.as_ref().map(|p| p.density.clone()).unwrap_or_default());
                        let n = levels.len().max(1) as f64;
                        levels
                            .into_iter()
                            .enumerate()
                            .map(|(k, d)| {
                                let opacity = format!("{:.3}", 0.15 + 0.85 * (k as f64 + 1.0) / n);
                                view! { <path data-level=k + 1 fill-opacity=opacity d=d /> }
                            })
                            .collect_view()
                    }}
                </g>
            }
            .into_any()
        }
        None => {
            let fill = color.clone();
            view! {
                <g class="vrt-spot-circles" fill=fill>
                    {move || {
                        projected
                            .with(|p| p.as_ref().map(|p| p.spots.clone()).unwrap_or_default())
                            .into_iter()
                            .map(|s| view! {
                                <circle
                                    class="vrt-spot"
                                    data-testid="vrt-spot"
                                    cx=format!("{:.2}", s.x)
                                    cy=format!("{:.2}", s.y)
                                    r=format!("{:.2}", s.r)
                                    data-weight=s.weight
                                />
                            })
                            .collect_view()
                    }}
                </g>
            }
            .into_any()
        }
    };
    view! {
        <g
            class="vrt-spots"
            data-testid="vrt-spots"
            data-layer=layer
            data-energy=energy
            data-spots=spots
            data-color=color
        >
            {drawing}
        </g>
    }
}

/// A length in mm for the attributes: `2`, `2.5`.
fn short_mm(v: f64) -> String {
    let text = format!("{v:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// The SVG of a beam's-eye view (`vrt-bev`): graticule, jaws (dashed when an MLC or a photon
/// beam's cone (`vrt-bev-applicator`) shapes the field; none for an electron beam, whose
/// applicator (`vrt-bev-applicator`) and insert
/// (`vrt-bev-insert`, its shielding blocks dashed in `vrt-bev-shielding`) are drawn thin
/// instead, `data-points` each), each of the `layers` of a dual-layer MLC thin
/// (`vrt-bev-layer`, `data-layer`, `data-points`), aperture (`data-points`: its outlines in
/// CSS pixels, `;` between them) in the colour of the beam, a cross on the isocentre; for an ion
/// beam the spots of its shown layer instead of any field and jaws (`spots_view`); hidden until
/// the camera looks from its source.
fn bev_view(head: BevHead, projected: Memo<Option<BevOverlay>>) -> impl IntoView {
    let BevHead {
        name,
        color,
        mlc,
        layers,
        electron,
        applicator,
        ion,
    } = head;
    let has_ion = ion.is_some();
    let layer_views = layers
        .into_iter()
        .map(|layer| {
            let outlines = move || {
                projected.with(|p| {
                    p.as_ref()
                        .and_then(|p| p.layers.iter().find(|(n, _)| *n == layer))
                        .map(|(_, o)| o.clone())
                        .unwrap_or_default()
                })
            };
            let points = move || {
                outlines()
                    .iter()
                    .map(|o| points_attr(o))
                    .collect::<Vec<_>>()
                    .join(";")
            };
            let d = move || polygons_d(&outlines());
            view! {
                <g
                    class="vrt-bev-layer"
                    data-testid="vrt-bev-layer"
                    data-layer=layer.to_string()
                    stroke=color
                    data-points=points
                >
                    <path d=d />
                </g>
            }
        })
        .collect_view();
    let with = move |f: fn(&BevOverlay) -> String| {
        move || projected.with(|p| p.as_ref().map(f).unwrap_or_default())
    };
    let label = move |end: fn(&BevOverlay) -> Option<(f64, f64)>, x: bool| {
        move || {
            projected.with(|p| {
                p.as_ref()
                    .and_then(end)
                    .map(|(px, py)| {
                        if x {
                            format!("{:.1}", px + LABEL_OFFSET_PX)
                        } else {
                            format!("{:.1}", py - LABEL_OFFSET_PX)
                        }
                    })
                    .unwrap_or_default()
            })
        }
    };
    view! {
        <g
            class="vrt-bev"
            data-testid="vrt-bev"
            data-beam=name
            display=move || if projected.with(Option::is_some) { "inline" } else { "none" }
        >
            <g class="vrt-bev-graticule" data-testid="vrt-bev-graticule">
                <path d=with(|p| p.graticule.clone()) />
                <text x=label(|p| p.x2, true) y=label(|p| p.x2, false)>"X2"</text>
                <text x=label(|p| p.y2, true) y=label(|p| p.y2, false)>"Y2"</text>
            </g>
            {ion.map(|head| spots_view(head, projected))}
            {(!electron && !has_ion).then(|| view! {
                <g
                    class=if mlc || applicator { "vrt-bev-jaws dashed" } else { "vrt-bev-jaws" }
                    data-testid="vrt-bev-jaws"
                    stroke=color
                >
                    <path d=with(|p| p.jaws.as_ref().map(|j| polygons_d(std::slice::from_ref(j))).unwrap_or_default()) />
                </g>
            })}
            {applicator.then(|| view! {
                <g
                    class="vrt-bev-applicator"
                    data-testid="vrt-bev-applicator"
                    stroke=color
                    data-points=with(|p| p.applicator.as_ref().map(|a| points_attr(a)).unwrap_or_default())
                >
                    <path d=with(|p| p.applicator.as_ref().map(|a| polygons_d(std::slice::from_ref(a))).unwrap_or_default()) />
                </g>
            })}
            {electron.then(|| view! {
                <g
                    class="vrt-bev-insert"
                    data-testid="vrt-bev-insert"
                    stroke=color
                    data-points=with(|p| p.inserts.iter().map(|o| points_attr(o)).collect::<Vec<_>>().join(";"))
                >
                    <path d=with(|p| polygons_d(&p.inserts)) />
                </g>
                <g class="vrt-bev-shielding" data-testid="vrt-bev-shielding" stroke=color>
                    <path d=with(|p| polygons_d(&p.shielding)) />
                </g>
            })}
            {layer_views}
            <g
                class="vrt-bev-aperture"
                data-testid="vrt-bev-aperture"
                stroke=color
                data-points=with(|p| p.aperture.iter().map(|o| points_attr(o)).collect::<Vec<_>>().join(";"))
            >
                <path d=with(|p| polygons_d(&p.aperture)) />
            </g>
            <path
                class="vrt-bev-centre"
                stroke=color
                d=with(|p| p.centre.map(|(x, y)| cross_arms(x, y)).unwrap_or_default())
            />
        </g>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::rtstruct::{Contour, ContourKind, GeometryReference, Roi, RtStruct};
    use oxideviewer_core::stack::ImageStack;
    use oxideviewer_core::study::InstanceMeta;
    use oxideviewer_core::volume::VolumeBuilder;
    use serde_json::json;

    fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    /// The seed's footprint on a coarse grid: 64 × 64 pixels of 4 mm (x, y from −128 to 128),
    /// 32 slices of 4 mm from z = 0 (z from −2 to 126).
    fn ct() -> Volume {
        let instances: Vec<InstanceMeta> = (0..32)
            .map(|k| {
                let attributes = json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": ["2"]},
                    "00080018": {"vr": "UI", "Value": [format!("2.{k}")]},
                    "00280010": {"vr": "US", "Value": [64]},
                    "00280011": {"vr": "US", "Value": [64]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": [-126.0, -126.0, 4.0 * f64::from(k)]},
                    "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                    "00280030": {"vr": "DS", "Value": [4.0, 4.0]}
                });
                InstanceMeta::from_json(&DicomJson::from_value(attributes).unwrap()).unwrap()
            })
            .collect();
        let stack = ImageStack::from_series(instances);
        let mut builder = VolumeBuilder::new(&stack, 64 << 20).unwrap();
        for k in 0..stack.len() {
            assert!(builder.insert(k, &vec![0.0; 64 * 64]));
        }
        builder.finish().unwrap()
    }

    /// The seed's marks (`Isocentre` at (0, 0, 64), `Trajet` (−100, 0, 64) → (−40, 0, 64) →
    /// (−40, 40, 64)), a closed `GTV` square and `Ailleurs`, a point in another frame.
    fn structures() -> StructureGeometry {
        let roi = |number: i32, name: &str, kind: ContourKind, points: Vec<Vec3>| Roi {
            number,
            name: name.into(),
            frame_of_reference_uid: Some("F".into()),
            color: Some([number as u8, 0, 0]),
            interpreted_type: Some("ORGAN".into()),
            contours: vec![Contour {
                kind,
                points,
                image: None,
            }],
            ..Roi::default()
        };
        let mut elsewhere = roi(9, "Ailleurs", ContourKind::Point, vec![v(10.0, 10.0, 64.0)]);
        elsewhere.frame_of_reference_uid = Some("G".into());
        let rt = RtStruct {
            frame_of_reference_uids: vec!["F".into()],
            rois: vec![
                roi(
                    2,
                    "GTV",
                    ContourKind::ClosedPlanar,
                    vec![
                        v(-10.0, -10.0, 64.0),
                        v(10.0, -10.0, 64.0),
                        v(10.0, 10.0, 64.0),
                        v(-10.0, 10.0, 64.0),
                    ],
                ),
                roi(4, "Isocentre", ContourKind::Point, vec![v(0.0, 0.0, 64.0)]),
                roi(
                    6,
                    "Trajet",
                    ContourKind::OpenPlanar,
                    vec![
                        v(-100.0, 0.0, 64.0),
                        v(-40.0, 0.0, 64.0),
                        v(-40.0, 40.0, 64.0),
                    ],
                ),
                elsewhere,
            ],
            ..RtStruct::default()
        };
        let reference = GeometryReference {
            frame_of_reference_uid: Some("F".into()),
            normal: Some(v(0.0, 0.0, 1.0)),
            spacing: Some(4.0),
        };
        StructureGeometry::build(&rt, &reference)
    }

    /// x, y as screen coordinates (a view from the head, 1 px per mm).
    fn above(p: Vec3) -> Option<(f64, f64)> {
        Some((p.x, p.y))
    }

    /// No near plane (an orthographic camera): the whole segment.
    fn whole(a: Vec3, b: Vec3) -> Option<(Vec3, Vec3)> {
        Some((a, b))
    }

    fn marks(hidden: &[i32], crop: Option<CropBox>) -> Vec<RtMark> {
        let (volume, geometry) = (ct(), structures());
        let hidden: BTreeSet<i32> = hidden.iter().copied().collect();
        let sources = [MarkSource {
            sop: "RT",
            geometry: &geometry,
            hidden: &hidden,
        }];
        let crop = crop.unwrap_or_else(|| CropBox::full(&volume));
        rt_marks(&sources, &volume, &crop, &whole, &above)
    }

    fn named(marks: &[RtMark]) -> Vec<&str> {
        marks.iter().map(|m| m.name.as_str()).collect()
    }

    /// The pieces of a line mark, within 1e-9 px of `expected`.
    fn assert_line(shape: &MarkShape, expected: &[&[(f64, f64)]]) {
        let MarkShape::Line(pieces) = shape else {
            panic!("not a line: {shape:?}");
        };
        assert_eq!(pieces.len(), expected.len(), "{pieces:?}");
        for (piece, want) in pieces.iter().zip(expected) {
            assert_eq!(piece.len(), want.len(), "{pieces:?}");
            for (a, b) in piece.iter().zip(want.iter()) {
                assert!(
                    (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9,
                    "{pieces:?}"
                );
            }
        }
    }

    #[test]
    fn marks_of_points_and_lines() {
        let all = marks(&[], None);
        // The point and the open contour; neither the closed GTV nor another frame's point.
        assert_eq!(named(&all), ["Isocentre", "Trajet"]);
        assert_eq!(all[0].shape, MarkShape::Point((0.0, 0.0)));
        assert_eq!(
            (all[0].roi, all[0].set.as_str(), all[0].rgb),
            (4, "RT", [4, 0, 0])
        );
        assert_line(
            &all[1].shape,
            &[&[(-100.0, 0.0), (-40.0, 0.0), (-40.0, 40.0)]],
        );
        assert_eq!(mark_rois(&structures()).collect::<Vec<_>>(), [4, 6]);
        // Hidden by its eye: gone.
        assert_eq!(named(&marks(&[4], None)), ["Trajet"]);
        assert!(marks(&[4, 6], None).is_empty());
    }

    #[test]
    fn marks_follow_the_crop() {
        let full = CropBox::full(&ct());
        // z ≤ 60 (62 mm from the edge at z = −2): both marks out of the box.
        let mut low = full;
        low.max[2] = 62.0;
        assert!(marks(&[], Some(low)).is_empty());
        // x ≤ −60 (68 mm from the edge at x = −128): the point gone, the polyline cut at the
        // face, its second segment out.
        let mut left = full;
        left.max[0] = 68.0;
        let cut = marks(&[], Some(left));
        assert_eq!(named(&cut), ["Trajet"]);
        assert_line(&cut[0].shape, &[&[(-100.0, 0.0), (-60.0, 0.0)]]);
        // y ≤ 20 (148 mm from y = −128): the last segment cut at y = 20, one piece still.
        let mut near = full;
        near.max[1] = 148.0;
        let cut = marks(&[], Some(near));
        assert_eq!(named(&cut), ["Isocentre", "Trajet"]);
        assert_line(
            &cut[1].shape,
            &[&[(-100.0, 0.0), (-40.0, 0.0), (-40.0, 20.0)]],
        );
        // Out of the box at a vertex, then in again: two pieces.
        let mut middle = full;
        (middle.min[0], middle.max[0]) = (48.0, 98.0);
        let zigzag = [
            v(-50.0, 0.0, 64.0),
            v(-90.0, 0.0, 64.0),
            v(-50.0, 4.0, 64.0),
        ];
        let pieces = clipped_pieces(&zigzag, &ct(), &middle, &whole);
        assert_eq!(pieces.len(), 2, "{pieces:?}");
        assert!(
            (pieces[0][1] - v(-80.0, 0.0, 64.0)).norm() < 1e-9,
            "{pieces:?}"
        );
        assert!(
            (pieces[1][0] - v(-80.0, 1.0, 64.0)).norm() < 1e-9,
            "{pieces:?}"
        );
    }

    #[test]
    fn marks_off_the_image_plane_are_left_out() {
        let (volume, geometry) = (ct(), structures());
        let hidden = BTreeSet::new();
        let sources = [MarkSource {
            sop: "RT",
            geometry: &geometry,
            hidden: &hidden,
        }];
        let crop = CropBox::full(&volume);
        // Behind the eye of a perspective camera: x < −50 does not project.
        let behind = |p: Vec3| (p.x >= -50.0).then_some((p.x, p.y));
        let marks = rt_marks(&sources, &volume, &crop, &whole, &behind);
        assert_eq!(named(&marks), ["Isocentre", "Trajet"]);
        assert_line(&marks[1].shape, &[&[(-40.0, 0.0), (-40.0, 40.0)]]);
        let nothing = |_: Vec3| None;
        assert!(rt_marks(&sources, &volume, &crop, &whole, &nothing).is_empty());
    }

    #[test]
    fn marks_are_cut_at_the_near_plane() {
        let (volume, geometry) = (ct(), structures());
        let hidden = BTreeSet::new();
        let sources = [MarkSource {
            sop: "RT",
            geometry: &geometry,
            hidden: &hidden,
        }];
        let crop = CropBox::full(&volume);
        // A perspective camera at x = −51 looking along +x: its near plane (1 mm) at x = −50.
        let camera = Camera3D {
            target: v(0.0, 0.0, 64.0),
            rotation: [v(0.0, -1.0, 0.0), v(0.0, 0.0, 1.0), v(-1.0, 0.0, 0.0)],
            scale: 1.0,
            fit: 1.0,
            eye: Some(v(-51.0, 0.0, 64.0)),
        };
        let near = |a: Vec3, b: Vec3| camera.clip_near(a, b);
        // The polyline from x = −100 is cut where it crosses the near plane, not dropped up to
        // its next vertex; the point in front stays.
        let marks = rt_marks(&sources, &volume, &crop, &near, &above);
        assert_eq!(named(&marks), ["Isocentre", "Trajet"]);
        assert_line(
            &marks[1].shape,
            &[&[(-50.0, 0.0), (-40.0, 0.0), (-40.0, 40.0)]],
        );
        // The eye beyond everything: nothing in front of it.
        let past = Camera3D {
            eye: Some(v(200.0, 0.0, 64.0)),
            ..camera
        };
        let near = |a: Vec3, b: Vec3| past.clip_near(a, b);
        assert!(rt_marks(&sources, &volume, &crop, &near, &above).is_empty());
    }

    #[test]
    fn cross_arms_are_14_px() {
        assert_eq!(cross_arms(20.0, 30.0), "M6.0 30.0H34.0M20.0 16.0V44.0");
    }

    /// The seed's CT box on a coarser grid: 128 × 128 pixels of 2 mm from (−127.5, −127.5), 64
    /// slices of 2 mm from z = 0 (x, y ∈ [−128.5, 127.5], z ∈ [−1, 127], as the seed's).
    fn seed_ct() -> Volume {
        let instances: Vec<InstanceMeta> = (0..64)
            .map(|k| {
                let attributes = json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": ["2"]},
                    "00080018": {"vr": "UI", "Value": [format!("2.{k}")]},
                    "00280010": {"vr": "US", "Value": [128]},
                    "00280011": {"vr": "US", "Value": [128]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": [-127.5, -127.5, 2.0 * f64::from(k)]},
                    "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                    "00280030": {"vr": "DS", "Value": [2.0, 2.0]}
                });
                InstanceMeta::from_json(&DicomJson::from_value(attributes).unwrap()).unwrap()
            })
            .collect();
        let stack = ImageStack::from_series(instances);
        let mut builder = VolumeBuilder::new(&stack, 64 << 20).unwrap();
        for k in 0..stack.len() {
            assert!(builder.insert(k, &vec![0.0; 128 * 128]));
        }
        builder.finish().unwrap()
    }

    /// The lines of the seed's beams (`plans::tests::seed_plan`), `chosen` at `point`.
    fn seed_lines(chosen: Option<i32>, point: usize) -> Vec<BeamLines> {
        use crate::plans::tests::{FRAME, SOP, seed_plan};
        use crate::plans::{PlanInput, scene_3d};
        let plan = seed_plan();
        let input = PlanInput {
            sop: SOP,
            plan: &plan,
            shown: true,
            hidden: &[],
            envelopes: &[],
        };
        let chosen = chosen.map(|n| (SOP.to_owned(), Some(n)));
        let volume = seed_ct();
        scene_3d(&[input], Some(FRAME), chosen.as_ref(), point)
            .iter()
            .map(|b| beam_lines(b, &volume))
            .collect()
    }

    #[track_caller]
    fn assert_near(a: Vec3, b: Vec3) {
        assert!((a - b).norm() < 1e-6, "{a:?} ≠ {b:?}");
    }

    /// (part, field, segments) of each path of `lines`.
    fn parts(lines: &BeamLines) -> Vec<(Part, Option<usize>, usize)> {
        lines
            .paths
            .iter()
            .map(|p| (p.part, p.field, p.segments.len()))
            .collect()
    }

    #[test]
    fn beam_lines_of_the_seed() {
        use Part::*;
        let lines = seed_lines(None, 0);
        let [ap, lat, arc] = &lines[..] else {
            panic!("{} beams", lines.len());
        };
        // AP: its axis, the four edges, the 44 sides of its MLC aperture and its jaws.
        assert_eq!((ap.name.as_str(), ap.number, ap.point), ("AP", Some(1), 0));
        assert!(!ap.arc && !ap.selected);
        assert_eq!(
            parts(ap),
            [
                (AxisIn, Some(0), 1),
                (AxisOut, Some(0), 1),
                (Edge, Some(0), 4),
                (Outline, Some(0), 44),
                (Jaws, Some(0), 4)
            ]
        );
        assert_near(ap.source, v(0.0, -1000.0, 64.0));
        assert!((ap.reach_mm - 1127.5).abs() < 1e-6, "{}", ap.reach_mm);
        let corners = ap.corners.unwrap();
        for (c, want) in corners.iter().zip([
            v(-40.0, 0.0, 24.0),
            v(40.0, 0.0, 24.0),
            v(40.0, 0.0, 96.5),
            v(-40.0, 0.0, 96.5),
        ]) {
            assert_near(*c, want);
        }
        assert!((ap.aperture_area.unwrap() - 4067.5).abs() < 1e-6);
        assert_eq!((ap.outline_vertices, ap.fan), (44, 0));
        assert_near(ap.label_at, v(0.0, -128.5, 64.0));
        // Cut at the isocentre's depth.
        assert!(
            ap.paths
                .iter()
                .all(|p| (p.isocenter - v(0.0, 0.0, 64.0)).norm() < 1e-9)
        );
        // LAT G: jaws only, which are its outline (no separate jaws without MLC).
        assert_eq!(
            parts(lat),
            [
                (AxisIn, Some(0), 1),
                (AxisOut, Some(0), 1),
                (Edge, Some(0), 4),
                (Outline, Some(0), 4)
            ]
        );
        assert_near(lat.source, v(1000.0, 0.0, 64.0));
        assert!((lat.reach_mm - 1128.5).abs() < 1e-6, "{}", lat.reach_mm);
        assert!((lat.aperture_area.unwrap() - 10000.0).abs() < 1e-6);
        assert_eq!(lat.outline_vertices, 4);
        assert_near(lat.label_at, v(127.5, 0.0, 64.0));
        // The arc: its fields at its first and last points, then its fan of 73 axes and the
        // 72 steps of its source; the first point's field is the shown one.
        assert!(arc.arc);
        let field = |k| {
            [
                (AxisIn, Some(k), 1),
                (AxisOut, Some(k), 1),
                (Edge, Some(k), 4),
                (Outline, Some(k), 4),
            ]
        };
        let mut want = field(0).to_vec();
        want.extend(field(36));
        want.extend([(Spoke, None, 73), (Trajectory, None, 72)]);
        assert_eq!(parts(arc), want);
        assert_eq!(arc.fan, 73);
        assert!((arc.aperture_area.unwrap() - 6400.0).abs() < 1e-6);
        let current: Vec<bool> = arc.paths.iter().map(|p| p.current).collect();
        assert_eq!(
            current,
            [[true; 4], [false; 4]]
                .concat()
                .into_iter()
                .chain([false, false])
                .collect::<Vec<_>>()
        );
        assert!((arc.source - v(-17.452, 999.848, 64.0)).norm() < 1e-3);
        // Chosen at its point 18: three fields, the middle one shown (source in front).
        let lines = seed_lines(Some(3), 18);
        let arc = &lines[2];
        assert!(arc.selected && !lines[0].selected);
        let fields: Vec<Option<usize>> = arc
            .paths
            .iter()
            .filter(|p| p.part == Outline)
            .map(|p| p.field)
            .collect();
        assert_eq!(fields, [Some(0), Some(18), Some(36)]);
        let shown: Vec<Option<usize>> = arc
            .paths
            .iter()
            .filter(|p| p.current)
            .map(|p| p.field)
            .collect();
        assert_eq!(shown, [Some(18); 4]);
        assert_near(arc.source, v(0.0, -1000.0, 64.0));
    }

    /// Number of subpaths (`M`) and straight pieces (`L`) of a `d`.
    fn counts(d: &str) -> (usize, usize) {
        (d.matches('M').count(), d.matches('L').count())
    }

    /// The path of part `part` of the first field of `lines`.
    fn path(lines: &BeamLines, part: Part) -> &BeamPath {
        lines.paths.iter().find(|p| p.part == part).unwrap()
    }

    #[test]
    fn paths_are_cut_at_the_isocentre_depth() {
        use oxideviewer_core::vrt::View;
        let lines = seed_lines(None, 0);
        let (ap, lat) = (&lines[0], &lines[1]);
        let size = (512.0, 512.0);
        // Seen from the patient's left: LAT G comes toward the observer, its exit goes behind
        // the isocentre's plane; AP's axis lies in that plane, in front.
        let left = Camera3D::view(View::Left, &seed_ct(), size);
        let (front, behind) = path_d(path(lat, Part::AxisOut), &left, size, 1.0);
        assert_eq!((counts(&front), counts(&behind)), ((0, 0), (1, 1)));
        let (front, behind) = path_d(path(lat, Part::AxisIn), &left, size, 1.0);
        assert_eq!((counts(&front), counts(&behind)), ((1, 1), (0, 0)));
        for part in [Part::AxisIn, Part::AxisOut] {
            let (front, behind) = path_d(path(ap, part), &left, size, 1.0);
            assert_eq!(
                (counts(&front), counts(&behind)),
                ((1, 1), (0, 0)),
                "{part:?}"
            );
        }
        // AP's edges leave its source in that plane: those through x = +40 toward the
        // observer, those through x = −40 behind.
        let (front, behind) = path_d(path(ap, Part::Edge), &left, size, 1.0);
        assert_eq!(
            (counts(&front), counts(&behind)),
            ((2, 2), (2, 2)),
            "{front} | {behind}"
        );
        // Seen from the front, AP's aperture lies in the isocentre's plane: one closed piece of
        // 44 sides, nothing behind.
        let front_view = Camera3D::view(View::Anterior, &seed_ct(), size);
        let (front, behind) = path_d(path(ap, Part::Outline), &front_view, size, 1.0);
        assert_eq!((counts(&front), behind.as_str()), ((1, 44), ""));
        // In CSS pixels: twice as many device pixels.
        let (css, _) = path_d(path(ap, Part::Outline), &front_view, size, 2.0);
        let first = |d: &str| -> (f64, f64) {
            let xy: Vec<f64> = d[1..]
                .split('L')
                .next()
                .unwrap()
                .split(' ')
                .map(|n| n.parse().unwrap())
                .collect();
            (xy[0], xy[1])
        };
        let (a, b) = (first(&front), first(&css));
        assert!(
            (a.0 - 2.0 * b.0).abs() <= 0.1 && (a.1 - 2.0 * b.1).abs() <= 0.1,
            "{a:?} {b:?}"
        );
    }

    #[test]
    fn perspective_paths_stop_at_the_near_plane() {
        let lines = seed_lines(None, 0);
        let ap = &lines[0];
        let size = (512.0, 512.0);
        let frame = crate::plans::tests::seed_plan();
        let ap_frame = oxideviewer_core::rtplan::beam_frame(&frame, &frame.beams[0], 0).unwrap();
        let bev = Camera3D::beam_eye(&ap_frame, 100.0, size);
        // From the eye to the isocentre: from 1 mm in front of the eye, on the centre.
        let (front, behind) = path_d(path(ap, Part::AxisIn), &bev, size, 1.0);
        assert_eq!(
            (front.as_str(), behind.as_str()),
            ("M256.0 256.0L256.0 256.0", "")
        );
        // Behind the eye: nothing; across it, the part in front.
        let behind_eye = BeamPath {
            part: Part::AxisIn,
            field: Some(0),
            current: false,
            segments: vec![
                BeamSegment {
                    a: v(0.0, -1100.0, 64.0),
                    b: v(0.0, -1050.0, 64.0),
                    part: Part::AxisIn,
                },
                BeamSegment {
                    a: v(10.0, -1100.0, 64.0),
                    b: v(10.0, 0.0, 64.0),
                    part: Part::AxisIn,
                },
            ],
            isocenter: v(0.0, 0.0, 64.0),
        };
        let (front, behind) = path_d(&behind_eye, &bev, size, 1.0);
        assert_eq!((counts(&front), behind.as_str()), ((1, 1), ""), "{front}");
        // Its end on the isocentre's plane, 10 mm right of the centre (2.56 px per mm).
        assert!(front.ends_with("L281.6 256.0"), "{front}");
    }

    #[test]
    fn labels_and_isocentres_land_on_their_points() {
        use oxideviewer_core::vrt::View;
        let lines = seed_lines(None, 0);
        let size = (400.0, 300.0);
        let camera = Camera3D::view(View::Right, &seed_ct(), size);
        let iso = v(0.0, 0.0, 64.0);
        let projected = project_beams(
            &lines,
            &[(iso, "ISO · Plan fantôme".into())],
            &camera,
            size,
            2.0,
        );
        assert_eq!(projected.beams.len(), 3);
        assert_eq!(projected.beams[0].paths.len(), lines[0].paths.len());
        let at = |p: Vec3| {
            let (x, y, _) = camera.project(p, size);
            (x / 2.0, y / 2.0)
        };
        assert_eq!(projected.beams[1].label, Some(at(lines[1].label_at)));
        assert_eq!(projected.isocenters, [Some(at(iso))]);
    }

    /// The beam's-eye view of beam `number` of the seed's plan at its first point, and its
    /// camera on a canvas of `size` device pixels.
    fn seed_bev(number: i32, size: (f64, f64)) -> (BevTarget, Camera3D) {
        use crate::plans::tests::{FRAME, SOP, seed_plan};
        use crate::plans::{PlanInput, bev_target};
        use crate::vrt::{BevView, bev_camera};
        use oxideviewer_core::vrt::Modality3d;
        let plan = seed_plan();
        let input = PlanInput {
            sop: SOP,
            plan: &plan,
            shown: true,
            hidden: &[],
            envelopes: &[],
        };
        let view = BevView {
            plan: SOP.into(),
            beam: Some(number),
        };
        let target = bev_target(&[input], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        let camera = bev_camera(None, &target.frame, target.half_mm, size);
        (target, camera)
    }

    #[track_caller]
    fn assert_px(at: Option<(f64, f64)>, expected: (f64, f64)) {
        let (x, y) = at.unwrap();
        assert!(
            (x - expected.0).abs() < 0.01 && (y - expected.1).abs() < 0.01,
            "({x}, {y}) ≠ {expected:?}"
        );
    }

    /// The vertex of `polygons` nearest `p`.
    fn nearest(polygons: &[Vec<(f64, f64)>], p: (f64, f64)) -> Option<(f64, f64)> {
        polygons.iter().flatten().copied().min_by(|a, b| {
            let d = |q: &(f64, f64)| (q.0 - p.0).hypot(q.1 - p.1);
            d(a).total_cmp(&d(b))
        })
    }

    #[test]
    fn bev_overlay_of_the_seed() {
        let size = (512.0, 512.0);
        // AP: 2.56 px per mm, the anterior view's axes; the MLC's disc cut by Y2 = 32.5.
        let (ap, camera) = seed_bev(1, size);
        let drawn = bev_overlay(&ap, &camera, size, 1.0);
        assert_eq!(drawn.aperture.len(), 1);
        assert_eq!(drawn.aperture[0].len(), 44);
        assert_px(drawn.centre, (256.0, 256.0));
        // (35, 0, 54) and (18.5, 0, 96.5): vertices of the outline.
        assert_px(nearest(&drawn.aperture, (345.6, 281.6)), (345.6, 281.6));
        assert_px(nearest(&drawn.aperture, (303.36, 172.8)), (303.36, 172.8));
        // The jaws X [−40, 40], Y [−40, 32.5]: (X2, Y2) at (358.4, 172.8), right and up.
        let jaws = drawn.jaws.clone().unwrap();
        assert_px(Some(jaws[2]), (358.4, 172.8));
        assert_px(Some(jaws[0]), (153.6, 358.4));
        // The graticule: both axes to 90 mm, 18 ticks each; 50 mm right, a long tick.
        assert_eq!(drawn.graticule.matches('M').count(), 2 * (1 + 18));
        assert!(
            drawn.graticule.contains("M384.0 262.0L384.0 250.0"),
            "{}",
            drawn.graticule
        );
        assert!(
            drawn.graticule.contains("M281.6 259.0L281.6 253.0"),
            "{}",
            drawn.graticule
        );
        assert_px(drawn.x2, (486.4, 256.0));
        assert_px(drawn.y2, (256.0, 25.6));
        // CSS pixels: half the device pixels at a ratio of 2.
        let css = bev_overlay(&ap, &camera, size, 2.0);
        assert_px(css.jaws.unwrap().get(2).copied(), (179.2, 86.4));
        // LAT G, collimator 90: the field turns, X2 up, Y2 (the long side, 70 mm) toward the
        // anterior, on the left; 1.828571 px per mm.
        let (lat, camera) = seed_bev(2, size);
        let drawn = bev_overlay(&lat, &camera, size, 1.0);
        let jaws = drawn.jaws.clone().unwrap();
        assert_px(Some(jaws[2]), (128.0, 164.571));
        assert_px(Some(jaws[0]), (310.857, 347.429));
        assert_eq!(drawn.aperture.len(), 1);
        assert_eq!(drawn.graticule.matches('M').count(), 2 * (1 + 24));
        assert_px(drawn.x2, (256.0, 25.6));
        assert_px(drawn.y2, (25.6, 256.0));
        // Without an aperture: neither outline nor jaws, the graticule stays.
        let bare = BevTarget { field: None, ..lat };
        let drawn = bev_overlay(&bare, &camera, size, 1.0);
        assert!(drawn.aperture.is_empty() && drawn.jaws.is_none());
        assert!(!drawn.graticule.is_empty());
        assert_eq!(
            polygons_d(&[vec![(1.0, 2.0), (3.0, 4.0), (5.0, 6.0)]]),
            "M1.0 2.0L3.0 4.0L5.0 6.0Z"
        );
    }

    #[test]
    fn dual_layer_beams_draw_each_layer() {
        use crate::plans::tests::{FRAME, SOP, dual_layer_plan};
        use crate::plans::{PlanInput, bev_target, scene_3d};
        use crate::vrt::{BevView, bev_camera};
        use Part::*;
        use oxideviewer_core::vrt::Modality3d;
        let plan = dual_layer_plan();
        let field = aperture_of(&plan);
        let vertices = |k: usize| field.layers[k].outlines.iter().map(Vec::len).sum::<usize>();
        let input = PlanInput {
            sop: SOP,
            plan: &plan,
            shown: true,
            hidden: &[],
            envelopes: &[],
        };
        // In 3D: each layer thin, between the aperture and the jaws.
        let volume = seed_ct();
        let lines: Vec<BeamLines> = scene_3d(&[input], Some(FRAME), None, 0)
            .iter()
            .map(|b| beam_lines(b, &volume))
            .collect();
        let outline = field.outlines.iter().map(Vec::len).sum::<usize>();
        assert_eq!(
            parts(&lines[0]),
            [
                (AxisIn, Some(0), 1),
                (AxisOut, Some(0), 1),
                (Edge, Some(0), 4),
                (Outline, Some(0), outline),
                (Layer(1), Some(0), vertices(0)),
                (Layer(2), Some(0), vertices(1)),
                (Jaws, Some(0), 4)
            ]
        );
        let path = &lines[0].paths[4];
        assert_eq!(
            part_class(path),
            ("vrt-beam-layer", "vrt-beam-layer".to_owned())
        );
        // In its beam's-eye view: both layers, each as its polygons.
        let size = (512.0, 512.0);
        let view = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let input = PlanInput {
            sop: SOP,
            plan: &plan,
            shown: true,
            hidden: &[],
            envelopes: &[],
        };
        let target = bev_target(&[input], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        let camera = bev_camera(None, &target.frame, target.half_mm, size);
        let drawn = bev_overlay(&target, &camera, size, 1.0);
        let layers: Vec<(u8, usize)> = drawn
            .layers
            .iter()
            .map(|(n, o)| (*n, o.iter().map(Vec::len).sum()))
            .collect();
        assert_eq!(layers, [(1, vertices(0)), (2, vertices(1))]);
        // Layer 1 is the seed's MLC: its disc, cut by Y2 = 32.5, the vertex (35, 0, 54).
        assert_px(nearest(&drawn.layers[0].1, (345.6, 281.6)), (345.6, 281.6));
        assert_eq!(drawn.aperture.len(), 1);
        // The seed's single layer: none.
        let (ap, camera) = seed_bev(1, size);
        assert!(bev_overlay(&ap, &camera, size, 1.0).layers.is_empty());
    }

    /// The aperture of « AP » of `plan` at its first point.
    fn aperture_of(plan: &oxideviewer_core::rtplan::RtPlan) -> oxideviewer_core::rtplan::Aperture {
        oxideviewer_core::rtplan::aperture(&plan.beams[0], 0).unwrap()
    }

    #[test]
    fn coordinates_never_say_minus_zero() {
        assert_eq!(mm_attr(-1e-12), "0.0");
        assert_eq!(mm_attr(-0.04), "0.0");
        assert_eq!(mm_attr(-17.452), "-17.5");
        assert_eq!(point_attr(v(-1e-13, -1000.0, 64.0)), "0.0,-1000.0,64.0");
    }

    #[test]
    fn electron_beams_draw_applicator_and_insert() {
        use crate::plans::tests::{FRAME, SOP, electron_plan};
        use crate::plans::{PlanInput, bev_target, scene_3d};
        use crate::vrt::{BevView, bev_camera};
        use Part::*;
        use oxideviewer_core::vrt::Modality3d;
        let plan = electron_plan();
        let input = || PlanInput {
            sop: SOP,
            plan: &plan,
            shown: true,
            hidden: &[],
            envelopes: &[],
        };
        // In 3D: the axis, eight dashed edges, the insert's 32 sides; never the jaws.
        let volume = seed_ct();
        let lines: Vec<BeamLines> = scene_3d(&[input()], Some(FRAME), None, 0)
            .iter()
            .map(|b| beam_lines(b, &volume))
            .collect();
        assert_eq!(
            parts(&lines[0]),
            [
                (AxisIn, Some(0), 1),
                (AxisOut, Some(0), 1),
                (ElectronEdge, Some(0), 8),
                (Outline, Some(0), 32)
            ]
        );
        assert_eq!(
            part_class(&lines[0].paths[2]),
            ("vrt-beam-edge", "vrt-beam-edge electron".to_owned())
        );
        // `data-aperture-area`: the electron field's (applicator ∩ insert).
        let area = lines[0].aperture_area.unwrap();
        assert!((area - 2809.3).abs() < 0.1, "{area}");
        assert_eq!(lines[0].outline_vertices, 32);
        // The corners: the applicator's square.
        assert_near(lines[0].corners.unwrap()[2], v(50.0, 0.0, 114.0));
        // Its beam's-eye view: applicator and insert, no jaws; 2.56 px per mm.
        let size = (512.0, 512.0);
        let view = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let target = bev_target(&[input()], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        let camera = bev_camera(None, &target.frame, target.half_mm, size);
        let drawn = bev_overlay(&target, &camera, size, 1.0);
        assert!(drawn.jaws.is_none());
        let applicator = drawn.applicator.clone().unwrap();
        assert_eq!(applicator.len(), 4);
        assert_px(Some(applicator[2]), (384.0, 128.0));
        assert_eq!(drawn.inserts.len(), 1);
        assert_eq!(drawn.inserts[0].len(), 32);
        assert_px(Some(drawn.inserts[0][0]), (332.8, 256.0));
        assert!(drawn.shielding.is_empty());
        assert_eq!(drawn.aperture.len(), 1);
        assert_px(nearest(&drawn.aperture, (332.8, 256.0)), (332.8, 256.0));
        // A photon beam has neither applicator nor insert.
        let (ap, camera) = seed_bev(1, size);
        let photon = bev_overlay(&ap, &camera, size, 1.0);
        assert!(photon.applicator.is_none() && photon.inserts.is_empty());
    }

    #[test]
    fn photon_cones_draw_their_applicator() {
        use crate::plans::tests::{FRAME, SOP, cone_plan};
        use crate::plans::{PlanInput, bev_target, scene_3d};
        use crate::vrt::{BevView, bev_camera};
        use Part::*;
        use oxideviewer_core::rtplan::{ApplicatorShape, CIRCLE_SIDES};
        use oxideviewer_core::vrt::Modality3d;
        let plan = cone_plan(Some(ApplicatorShape::Circle(20.0)));
        let input = || PlanInput {
            sop: SOP,
            plan: &plan,
            shown: true,
            hidden: &[],
            envelopes: &[],
        };
        // In 3D: the jaws' edges and rectangle, the cone's 64 sides as the outline.
        let volume = seed_ct();
        let lines: Vec<BeamLines> = scene_3d(&[input()], Some(FRAME), None, 0)
            .iter()
            .map(|b| beam_lines(b, &volume))
            .collect();
        assert_eq!(
            parts(&lines[0]),
            [
                (AxisIn, Some(0), 1),
                (AxisOut, Some(0), 1),
                (Edge, Some(0), 4),
                (Outline, Some(0), CIRCLE_SIDES),
                (Jaws, Some(0), 4)
            ]
        );
        assert!((lines[0].aperture_area.unwrap() - 313.655).abs() < 1e-3);
        // Its beam's-eye view: the jaws (dashed with the MLC), the applicator's opening and
        // the cut aperture, both on the circle of 10 mm (25.6 px at 2.56 px per mm).
        let size = (512.0, 512.0);
        let view = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let target = bev_target(&[input()], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        let camera = bev_camera(None, &target.frame, target.half_mm, size);
        let drawn = bev_overlay(&target, &camera, size, 1.0);
        assert!(drawn.jaws.is_some());
        let applicator = drawn.applicator.clone().unwrap();
        assert_eq!(applicator.len(), CIRCLE_SIDES);
        assert_eq!(drawn.aperture.len(), 1);
        assert_eq!(drawn.aperture[0].len(), CIRCLE_SIDES);
        let px_per_mm = camera.scale;
        for &(x, y) in applicator.iter().chain(&drawn.aperture[0]) {
            let r = (x - 256.0).hypot(y - 256.0);
            assert!((r - 10.0 * px_per_mm).abs() < 0.01, "{r}");
        }
        assert!(drawn.inserts.is_empty());
    }

    #[test]
    fn ion_beams_draw_their_envelope_and_spots() {
        use crate::plans::tests::{FRAME, SOP, ion_plan};
        use crate::plans::{PlanInput, bev_target, envelopes, scene_3d};
        use crate::vrt::{BevView, bev_camera};
        use Part::*;
        use oxideviewer_core::vrt::{Modality3d, project_spots};
        let plan = ion_plan();
        let hulls = envelopes(&plan);
        let input = || PlanInput {
            sop: SOP,
            plan: &plan,
            shown: true,
            hidden: &[],
            envelopes: &hulls,
        };
        // In 3D: the axis and the envelope of the spots of every layer, nothing else.
        let volume = seed_ct();
        let lines: Vec<BeamLines> = scene_3d(&[input()], Some(FRAME), None, 0)
            .iter()
            .map(|b| beam_lines(b, &volume))
            .collect();
        let n = hulls[0].len();
        assert_eq!(
            parts(&lines[0]),
            [
                (AxisIn, Some(0), 1),
                (AxisOut, Some(0), 1),
                (IonEnvelope, Some(0), n)
            ]
        );
        assert_eq!(
            part_class(&lines[0].paths[2]),
            ("vrt-ion-envelope", "vrt-ion-envelope".to_owned())
        );
        assert_eq!((lines[0].envelope_vertices, lines[0].layer), (n, Some(0)));
        assert_eq!(lines[0].aperture_area, None);
        // From the mean virtual SAD (gantry 90°: +x); the envelope in the isocentre plane.
        assert_near(lines[0].source, v(1900.0, 0.0, 64.0));
        let envelope = &lines[0].paths[2].segments;
        assert!(envelope.iter().all(|s| s.a.x.abs() < 1e-9));
        // A passive beam: its axis alone.
        let mut passive = plan.clone();
        passive.beams[0].ion_beam.as_mut().unwrap().scan_mode =
            oxideviewer_core::rtplan::ScanMode::Uniform;
        let lines: Vec<BeamLines> = scene_3d(
            &[PlanInput {
                plan: &passive,
                envelopes: &[],
                ..input()
            }],
            Some(FRAME),
            None,
            0,
        )
        .iter()
        .map(|b| beam_lines(b, &volume))
        .collect();
        assert_eq!(
            parts(&lines[0]),
            [(AxisIn, Some(0), 1), (AxisOut, Some(0), 1)]
        );
        // Its beam's-eye view at layer 2: its 49 spots where the core projects them, no
        // field, no jaws; 2.56 px per mm.
        let size = (512.0, 512.0);
        let view = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let target = bev_target(&[input()], Some(FRAME), Modality3d::Ct, &view, 1).unwrap();
        let camera = bev_camera(None, &target.frame, target.half_mm, size);
        let drawn = bev_overlay(&target, &camera, size, 2.0);
        assert!(drawn.jaws.is_none() && drawn.aperture.is_empty());
        assert!(drawn.density.is_empty());
        assert_eq!(drawn.spots.len(), 49);
        let layer = &plan.beams[0].ion_beam.as_ref().unwrap().layers[1];
        let oracle = project_spots(&camera, &target.frame, layer, size);
        for (spot, (x, y)) in drawn.spots.iter().zip(oracle) {
            assert_px(Some((spot.x, spot.y)), (x / 2.0, y / 2.0));
        }
        let edge = drawn
            .spots
            .iter()
            .zip(&layer.spots)
            .find(|(_, s)| (s.x, s.y) == (20.0, 0.0))
            .unwrap()
            .0;
        assert_px(Some((edge.x, edge.y)), (128.0 + 25.6, 128.0));
        assert_eq!(edge.weight, "1.5");
        assert!((edge.r - SPOT_RADIUS_PX * 0.75f64.sqrt()).abs() < 1e-12);
        // A dense layer: its density, one path per level, no circle.
        let mut dense = plan.clone();
        let layer = &mut dense.beams[0].ion_beam.as_mut().unwrap().layers[0];
        layer.spots = (0..3000)
            .map(|k| oxideviewer_core::rtplan::Spot {
                x: -15.0 + 0.01 * k as f64,
                y: 1.0,
                weight: 1.0,
                meterset: None,
            })
            .collect();
        let target = bev_target(
            &[PlanInput {
                plan: &dense,
                envelopes: &[],
                ..input()
            }],
            Some(FRAME),
            Modality3d::Ct,
            &view,
            0,
        )
        .unwrap();
        let camera = bev_camera(None, &target.frame, target.half_mm, size);
        let drawn = bev_overlay(&target, &camera, size, 1.0);
        assert!(drawn.spots.is_empty());
        assert_eq!(drawn.density.len(), crate::plans::DENSITY_LEVELS);
        // 16 cells of 2 mm: 200 spots in the 14 inner ones (the last level), 100 in the two at
        // the ends (half the largest sum: level 4); each a closed square.
        let full = drawn.density.last().unwrap();
        assert_eq!(full.matches('Z').count(), 14);
        assert!(
            full.starts_with("M220.2 256.0L225.3 256.0L225.3 250.9L220.2 250.9Z"),
            "{full}"
        );
        assert_eq!(drawn.density[3].matches('Z').count(), 2);
        // A photon beam has no spots.
        let (ap, camera) = seed_bev(1, size);
        let photon = bev_overlay(&ap, &camera, size, 1.0);
        assert!(photon.spots.is_empty() && photon.density.is_empty());
    }
}
