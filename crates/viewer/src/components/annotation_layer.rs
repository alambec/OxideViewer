//! SVG layer drawing the annotations of the displayed slice over the canvas,
//! and the region of a report link being followed (`Highlight`).

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::annotation::{
    self, AnnotationKind, Measurement, image_to_world, measure, world_to_image,
};
use oxideviewer_core::camera::Camera2D;
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::sr::view::Outline;

use crate::annotations::{Annotation, AnnotationStore};
use crate::data::DecodedFrame;
use crate::i18n::measure_words;
use crate::sr_links::Highlight;
use crate::trace::Trace;

/// What the layer needs to place and measure annotations on the shown slice.
#[derive(Clone)]
pub struct LayerView {
    pub series_uid: String,
    pub slice: usize,
    /// The series shown, or the one its MPR plane is reconstructed from:
    /// measurements drawn on a plane of it show on coplanar images.
    pub base_series_uid: String,
    /// Half the distance to the next image, mm (coplanar within it).
    pub half_step: f64,
    /// Camera in device pixels and the view size in device pixels.
    pub camera: Camera2D,
    pub size: (f64, f64),
    pub dpr: f64,
    pub plane: Option<ImagePlane>,
    pub frame: Option<Arc<DecodedFrame>>,
    /// Unit of modality values (`HU` for CT).
    pub unit: &'static str,
    /// The cell shows a slab (BF-04): `frame` is its central frame, and the values measured
    /// say so (`measure_values::on_central_plane`).
    pub central_plane: bool,
}

impl LayerView {
    /// CSS position of a patient-space point.
    pub fn to_css(&self, w: Vec3) -> (f64, f64) {
        let image = world_to_image(self.plane.as_ref(), w);
        let s = self.camera.image_to_screen(image, self.size);
        (s.0 / self.dpr, s.1 / self.dpr)
    }

    /// CSS position of a point of the continuous image frame (0,0 at the
    /// corner of the first pixel).
    pub fn image_to_css(&self, p: (f64, f64)) -> (f64, f64) {
        let s = self.camera.image_to_screen(p, self.size);
        (s.0 / self.dpr, s.1 / self.dpr)
    }

    /// Patient-space point under a CSS position.
    pub fn css_to_world(&self, p: (f64, f64)) -> Vec3 {
        let image = self
            .camera
            .screen_to_image((p.0 * self.dpr, p.1 * self.dpr), self.size);
        image_to_world(self.plane.as_ref(), image)
    }

    fn label(&self, a: &Annotation) -> String {
        if a.kind == AnnotationKind::Arrow {
            return a.label.clone();
        }
        let values = self
            .frame
            .as_ref()
            .filter(|f| !f.values.is_empty())
            .map(|f| (f.values.as_slice(), f.width, f.height));
        let m = measure(a, self.plane.as_ref(), values);
        let text = measurement_label(a, &m, self.unit, self.plane.is_some());
        crate::measure_values::on_central_plane(text, &m, self.central_plane, &measure_words())
    }
}

/// Text of a measurement of `a` in the current language
/// (`annotation::measurement_label`: « Cobb 53.1° », « 123.4 mm
/// (3 segments) »).
pub(crate) fn measurement_label(
    a: &Annotation,
    m: &Measurement,
    unit: &str,
    calibrated: bool,
) -> String {
    annotation::measurement_label(a, m, unit, calibrated, &measure_words())
}

/// Points of an SVG `points` attribute.
fn point_list(points: &[(f64, f64)]) -> String {
    points
        .iter()
        .map(|p| format!("{:.1},{:.1}", p.0, p.1))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `data-points` of an annotation: its points in the continuous image frame
/// of the shown plane (`world_to_image`), as JSON `[[x,y],…]` rounded to
/// 10⁻⁴ pixel, so a test recomputes what was really placed (`null` for a
/// coordinate that is not finite).
pub(crate) fn image_points_attr(points: &[Vec3], plane: Option<&ImagePlane>) -> String {
    let number = |v: f64| {
        let r = (v * 1e4).round() / 1e4;
        if r.is_finite() {
            // `-0` reads as 0.
            format!("{}", r + 0.0)
        } else {
            "null".to_owned()
        }
    };
    let list = points
        .iter()
        .map(|&w| {
            let (x, y) = world_to_image(plane, w);
            format!("[{},{}]", number(x), number(y))
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("[{list}]")
}

/// Reading helpers of a Cobb angle (screen points: segment 1, then 2): for
/// each segment, the perpendicular from its end nearest the other segment,
/// towards it and as long as the distance between them, so that the two
/// perpendiculars meet at the angle read.
pub(crate) fn cobb_helpers(points: &[(f64, f64)]) -> Vec<((f64, f64), (f64, f64))> {
    let [a, b, c, d] = points else {
        return Vec::new();
    };
    let mid = |p: &(f64, f64), q: &(f64, f64)| ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
    let dist = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).hypot(p.1 - q.1);
    [((a, b), mid(c, d)), ((c, d), mid(a, b))]
        .into_iter()
        .filter_map(|((p, q), other)| {
            let len = dist(*p, *q);
            if len <= 0.0 || !len.is_finite() {
                return None;
            }
            let end = if dist(*p, other) <= dist(*q, other) {
                *p
            } else {
                *q
            };
            let normal = (-(q.1 - p.1) / len, (q.0 - p.0) / len);
            let towards = (other.0 - end.0, other.1 - end.1);
            let sign = if normal.0 * towards.0 + normal.1 * towards.1 < 0.0 {
                -1.0
            } else {
                1.0
            };
            let reach = dist(end, other);
            Some((
                end,
                (
                    end.0 + sign * normal.0 * reach,
                    end.1 + sign * normal.1 * reach,
                ),
            ))
        })
        .collect()
}

pub(crate) fn shape(a: &Annotation, points: &[(f64, f64)]) -> AnyView {
    match (a.kind, points) {
        (AnnotationKind::Length, [p, q]) => view! {
            <line x1=p.0 y1=p.1 x2=q.0 y2=q.1 />
        }
        .into_any(),
        (AnnotationKind::Arrow, [p, q]) => view! {
            <line x1=p.0 y1=p.1 x2=q.0 y2=q.1 marker-end="url(#arrowhead)" />
        }
        .into_any(),
        (AnnotationKind::Angle, pts) => {
            let list = pts
                .iter()
                .map(|p| format!("{:.1},{:.1}", p.0, p.1))
                .collect::<Vec<_>>()
                .join(" ");
            view! { <polyline points=list /> }.into_any()
        }
        (AnnotationKind::EllipseRoi, [p, q]) => view! {
            <ellipse
                cx=(p.0 + q.0) / 2.0
                cy=(p.1 + q.1) / 2.0
                rx=(q.0 - p.0).abs() / 2.0
                ry=(q.1 - p.1).abs() / 2.0
            />
        }
        .into_any(),
        (AnnotationKind::RectangleRoi, [p, q]) => view! {
            <rect x=p.0.min(q.0) y=p.1.min(q.1) width=(q.0 - p.0).abs() height=(q.1 - p.1).abs() />
        }
        .into_any(),
        (AnnotationKind::Probe, [p]) => view! {
            <line x1=p.0 - 6.0 y1=p.1 x2=p.0 + 6.0 y2=p.1 />
            <line x1=p.0 y1=p.1 - 6.0 x2=p.0 y2=p.1 + 6.0 />
        }
        .into_any(),
        (AnnotationKind::CobbAngle, [p, q, r, s]) => {
            let helpers = cobb_helpers(points)
                .into_iter()
                .map(|(m, n)| {
                    view! { <line class="cobb-helper" x1=m.0 y1=m.1 x2=n.0 y2=n.1 /> }
                })
                .collect_view();
            view! {
                <line x1=p.0 y1=p.1 x2=q.0 y2=q.1 />
                <line x1=r.0 y1=r.1 x2=s.0 y2=s.1 />
                {helpers}
            }
            .into_any()
        }
        // Segment 1 of a Cobb angle being drawn.
        (AnnotationKind::CobbAngle, [p, q]) => view! {
            <line x1=p.0 y1=p.1 x2=q.0 y2=q.1 />
        }
        .into_any(),
        (AnnotationKind::PolygonRoi | AnnotationKind::FreehandRoi, pts) if pts.len() >= 3 => {
            view! { <polygon points=point_list(pts) /> }.into_any()
        }
        (AnnotationKind::Polyline, pts) => view! { <polyline points=point_list(pts) /> }.into_any(),
        _ => ().into_any(),
    }
}

/// Where the measurement text goes: after the last point, or the arrow tail.
pub(crate) fn label_anchor(a: &Annotation, points: &[(f64, f64)]) -> (f64, f64) {
    let p = match a.kind {
        AnnotationKind::Arrow => points.first(),
        AnnotationKind::EllipseRoi | AnnotationKind::RectangleRoi => {
            return points
                .iter()
                .fold((f64::NEG_INFINITY, f64::INFINITY), |acc, p| {
                    (acc.0.max(p.0), acc.1.min(p.1))
                });
        }
        // The topmost vertex on screen.
        AnnotationKind::CobbAngle
        | AnnotationKind::PolygonRoi
        | AnnotationKind::FreehandRoi
        | AnnotationKind::Polyline => points.iter().min_by(|a, b| a.1.total_cmp(&b.1)),
        _ => points.last(),
    };
    p.copied().unwrap_or_default()
}

fn annotation_view(a: Annotation, view: &LayerView, selected: bool, draft: bool) -> AnyView {
    let points: Vec<(f64, f64)> = a.points.iter().map(|&w| view.to_css(w)).collect();
    let (lx, ly) = label_anchor(&a, &points);
    let label = view.label(&a);
    let kind = format!("{:?}", a.kind);
    let image_points = image_points_attr(&a.points, view.plane.as_ref());
    // A freehand region has no vertex handles: it moves whole.
    let handles = ((selected || draft) && a.kind.has_vertex_handles()).then(|| {
        points
            .iter()
            .map(|p| view! { <circle class="handle" cx=p.0 cy=p.1 r="4" /> })
            .collect_view()
    });
    view! {
        <g
            class="annotation"
            class:selected=selected
            data-testid=if draft { "annotation-draft" } else { "annotation" }
            data-kind=kind
            data-points=image_points
        >
            {shape(&a, &points)}
            {handles}
            <text x=lx + 8.0 y=ly - 8.0 data-testid=if draft { "annotation-draft-label" } else { "annotation-label" }>
                {label}
            </text>
        </g>
    }
    .into_any()
}

/// The multi-point annotation being drawn (`crate::trace`): dashed, its
/// vertices as handles, the ghost segment to the pointer and, for a polygon,
/// the closing segment back to its first vertex (marked once a press there
/// closes it).
fn trace_view(t: &Trace, view: &LayerView) -> AnyView {
    let a = t.preview();
    let points: Vec<(f64, f64)> = a.points.iter().map(|&w| view.to_css(w)).collect();
    let placed = t.points().len();
    let shape = match (a.kind, points.as_slice()) {
        (AnnotationKind::PolygonRoi, pts) if pts.len() >= 2 => {
            let (first, last) = (pts[0], pts[pts.len() - 1]);
            view! {
                <polyline points=point_list(pts) />
                <line class="trace-closing" x1=last.0 y1=last.1 x2=first.0 y2=first.1 />
            }
            .into_any()
        }
        (AnnotationKind::FreehandRoi | AnnotationKind::PolygonRoi, pts) => {
            view! { <polyline points=point_list(pts) /> }.into_any()
        }
        _ => shape(&a, &points),
    };
    let handles = (a.kind != AnnotationKind::FreehandRoi).then(|| {
        points
            .iter()
            .take(placed)
            .enumerate()
            .map(|(i, p)| {
                let first = i == 0 && t.closes_on_first();
                view! { <circle class="handle" class:first=first cx=p.0 cy=p.1 r=if first { "6" } else { "4" } /> }
            })
            .collect_view()
    });
    let (lx, ly) = label_anchor(&a, &points);
    let label = match a.kind {
        AnnotationKind::FreehandRoi => String::new(),
        _ => view.label(&a),
    };
    view! {
        <g
            class="annotation trace"
            data-testid="annotation-trace"
            data-kind=format!("{:?}", a.kind)
            data-points=placed.to_string()
        >
            {shape}
            {handles}
            <text x=lx + 8.0 y=ly - 8.0 data-testid="annotation-trace-label">{label}</text>
        </g>
    }
    .into_any()
}

/// Region of a report link, when it lies on the shown slice: a polyline (with
/// dots at its points), a polygon or dots.
fn highlight_view(h: &Highlight, view: &LayerView) -> Option<AnyView> {
    if h.series_uid != view.series_uid || h.slice != view.slice {
        return None;
    }
    let css =
        |points: &[Vec3]| -> Vec<(f64, f64)> { points.iter().map(|&w| view.to_css(w)).collect() };
    let list = |points: &[(f64, f64)]| {
        points
            .iter()
            .map(|p| format!("{:.1},{:.1}", p.0, p.1))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let dots = |points: &[(f64, f64)]| {
        points
            .iter()
            .map(|p| view! { <circle cx=p.0 cy=p.1 r="3" /> })
            .collect_view()
    };
    let shape = match &h.outline {
        Outline::Open(points) => {
            let points = css(points);
            view! { <polyline points=list(&points) /> {dots(&points)} }.into_any()
        }
        Outline::Closed(points) => view! { <polygon points=list(&css(points)) /> }.into_any(),
        Outline::Points(points) => dots(&css(points)).into_any(),
    };
    Some(view! { <g class="sr-highlight" data-testid="sr-highlight">{shape}</g> }.into_any())
}

#[component]
pub fn AnnotationLayer(
    annotations: AnnotationStore,
    draft: RwSignal<Option<Annotation>>,
    view: Signal<Option<LayerView>>,
    /// Region of the report link last followed.
    highlight: Signal<Option<Highlight>>,
    /// Multi-point annotation being drawn in the cell.
    #[prop(optional)]
    trace: Option<Signal<Option<Trace>>>,
) -> impl IntoView {
    let trace = trace.unwrap_or_else(|| Signal::stored(None));
    view! {
        <svg class="annotation-layer" xmlns="http://www.w3.org/2000/svg">
            <defs>
                <marker id="arrowhead" markerWidth="10" markerHeight="8" refX="9" refY="4" orient="auto">
                    <polygon points="0 0, 10 4, 0 8" />
                </marker>
            </defs>
            {move || {
                let Some(v) = view.get() else { return ().into_any() };
                let selected = annotations.selected.get();
                let mut shapes: Vec<AnyView> = annotations
                    .in_view(&v.series_uid, v.slice, &v.base_series_uid, v.plane.as_ref(), v.half_step)
                    .into_iter()
                    .map(|a| {
                        let is_selected = selected == Some(a.id);
                        annotation_view(a, &v, is_selected, false)
                    })
                    .collect();
                if let Some(d) = draft.get().filter(|d| d.series_uid == v.series_uid && d.slice == v.slice) {
                    shapes.push(annotation_view(d, &v, false, true));
                }
                if let Some(h) = highlight.with(|h| h.as_ref().and_then(|h| highlight_view(h, &v))) {
                    shapes.push(h);
                }
                shapes.into_any()
            }}
            {move || {
                let v = view.get()?;
                trace.with(|t| {
                    t.as_ref()
                        .filter(|t| t.series_uid() == v.series_uid && t.slice() == v.slice)
                        .map(|t| trace_view(t, &v))
                })
            }}
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cobb_helpers_are_perpendicular_and_meet_between_the_segments() {
        // Two lines tilted ±26.57° about the horizontal, one above the other.
        let points = [(-40.0, -20.0), (40.0, 20.0), (-40.0, 80.0), (40.0, 40.0)];
        let helpers = cobb_helpers(&points);
        assert_eq!(helpers.len(), 2);
        for ((from, to), (p, q)) in helpers
            .iter()
            .zip([(points[0], points[1]), (points[2], points[3])])
        {
            let along = (q.0 - p.0) * (to.0 - from.0) + (q.1 - p.1) * (to.1 - from.1);
            assert!(along.abs() < 1e-9, "{along}");
            // From the end nearest the other segment, towards it (downwards
            // for the upper one).
            assert!(*from == p || *from == q);
        }
        assert!(helpers[0].1.1 > helpers[0].0.1);
        assert!(helpers[1].1.1 < helpers[1].0.1);
        assert!(cobb_helpers(&points[..2]).is_empty());
    }

    #[test]
    fn data_points_are_image_points_rounded_to_a_ten_thousandth() {
        let plane = ImagePlane {
            position: Vec3::new(-127.5, -127.5, 64.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 2.0,
            col_spacing: 1.0,
            slice_thickness: None,
        };
        // Pixel centre (0, 0) is image point (0.5, 0.5); rows 2 mm apart.
        let points = [
            Vec3::new(-127.5, -127.5, 64.0),
            Vec3::new(-127.5 + 10.123_456, -127.5 + 3.0, 64.0),
        ];
        assert_eq!(
            image_points_attr(&points, Some(&plane)),
            "[[0.5,0.5],[10.6235,2]]"
        );
        assert_eq!(image_points_attr(&[], Some(&plane)), "[]");
        // Without geometry, image points are the stored ones; -0 is 0.
        let flat = [Vec3::new(-0.00001, 1.0, 0.0), Vec3::new(f64::NAN, 2.0, 0.0)];
        assert_eq!(image_points_attr(&flat, None), "[[0,1],[null,2]]");
    }

    #[test]
    fn cobb_and_polyline_labels_name_what_they_measure() {
        let mut a = Annotation {
            id: 0,
            kind: AnnotationKind::CobbAngle,
            series_uid: String::new(),
            sop_uid: String::new(),
            frame: 1,
            slice: 0,
            points: Vec::new(),
            label: String::new(),
            ..Default::default()
        };
        assert_eq!(
            measurement_label(&a, &Measurement::Angle(53.1301), "", true),
            "Cobb 53.1°"
        );
        a.kind = AnnotationKind::Polyline;
        a.points = vec![
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
            Vec3::new(3.0, 4.0, 0.0),
            Vec3::new(3.0, 10.0, 0.0),
            Vec3::new(9.0, 10.0, 0.0),
        ];
        // The empty segment is not counted.
        assert_eq!(
            measurement_label(&a, &Measurement::Length(17.0), "", true),
            "17.0 mm (3 segments)"
        );
        a.points.truncate(2);
        assert_eq!(
            measurement_label(&a, &Measurement::Length(5.0), "", true),
            "5.0 mm (1 segment)"
        );
        assert_eq!(measurement_label(&a, &Measurement::None, "", true), "");
    }

    #[test]
    fn label_anchor_of_the_new_kinds_is_the_topmost_vertex() {
        let a = Annotation {
            id: 0,
            kind: AnnotationKind::PolygonRoi,
            series_uid: String::new(),
            sop_uid: String::new(),
            frame: 1,
            slice: 0,
            points: Vec::new(),
            label: String::new(),
            ..Default::default()
        };
        let points = [(0.0, 10.0), (5.0, -3.0), (9.0, 4.0)];
        assert_eq!(label_anchor(&a, &points), (5.0, -3.0));
    }

    #[test]
    fn image_to_css_matches_to_css_of_the_same_point() {
        let plane = ImagePlane {
            position: Vec3::new(10.0, 20.0, 30.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 0.7,
            col_spacing: 0.7,
            slice_thickness: None,
        };
        let mut camera = Camera2D::fit((256, 256), (800.0, 600.0), 1.0);
        camera.quarter_turns = 3;
        camera.flip_h = true;
        let view = LayerView {
            series_uid: String::new(),
            slice: 0,
            base_series_uid: String::new(),
            half_step: 0.5,
            camera,
            size: (800.0, 600.0),
            dpr: 2.0,
            plane: Some(plane),
            frame: None,
            unit: "",
            central_plane: false,
        };
        let image = (37.25, 101.5);
        // The patient-space point that lands on `image`.
        let world = plane.position
            + plane.row_cosines.scale((image.0 - 0.5) * plane.col_spacing)
            + plane.col_cosines.scale((image.1 - 0.5) * plane.row_spacing);
        let (a, b) = (view.image_to_css(image), view.to_css(world));
        assert!(
            (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9,
            "{a:?} {b:?}"
        );
    }
}
