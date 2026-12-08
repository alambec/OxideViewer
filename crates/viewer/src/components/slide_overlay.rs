//! SVG drawn over a slide: its zones (one group transformed by the camera,
//! so that panning and zooming do not rebuild the paths), the measurements
//! drawn on it, and the drafts of the tools.

use leptos::prelude::*;
use oxideviewer_core::annotation::Annotation;
use oxideviewer_core::camera::Camera2D;
use oxideviewer_core::zone::{Polygon, Zone};

use crate::annotations::AnnotationStore;
use crate::components::annotation_layer::{label_anchor, shape};
use crate::zones::ZoneLayerState;

/// Camera of a slide viewport, to place base-level points in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlideLayerView {
    pub camera: Camera2D,
    /// Canvas size in device pixels.
    pub view: (f64, f64),
    pub dpr: f64,
}

impl SlideLayerView {
    pub fn to_css(&self, p: (f64, f64)) -> (f64, f64) {
        let s = self.camera.image_to_screen(p, self.view);
        (s.0 / self.dpr, s.1 / self.dpr)
    }

    /// SVG `matrix(a b c d e f)` taking base pixels to CSS pixels.
    fn transform(&self) -> String {
        affine_matrix(|p| self.to_css(p))
    }
}

/// SVG `matrix(a b c d e f)` of an affine map, from the images of the
/// origin and of the two unit vectors.
pub(crate) fn affine_matrix(map: impl Fn((f64, f64)) -> (f64, f64)) -> String {
    let o = map((0.0, 0.0));
    let x = map((1.0, 0.0));
    let y = map((0.0, 1.0));
    format!(
        "matrix({} {} {} {} {} {})",
        x.0 - o.0,
        x.1 - o.1,
        y.0 - o.0,
        y.1 - o.1,
        o.0,
        o.1
    )
}

/// Contour being drawn: CSS points, and whether it erases.
pub type ContourDraft = (Vec<(f64, f64)>, bool);

/// SVG path of a polygon and its holes (even-odd).
pub(crate) fn polygon_path(p: &Polygon, out: &mut String) {
    use std::fmt::Write;
    for ring in std::iter::once(&p.exterior).chain(&p.holes) {
        for (i, (x, y)) in ring.iter().enumerate() {
            let _ = write!(out, "{}{x:.2} {y:.2}", if i == 0 { "M" } else { "L" });
        }
        out.push('Z');
    }
}

fn zone_path(zone: &Zone) -> String {
    let mut d = String::new();
    for p in &zone.geometry.0 {
        polygon_path(p, &mut d);
    }
    d
}

fn rgb(c: [u8; 3]) -> String {
    format!("rgb({}, {}, {})", c[0], c[1], c[2])
}

#[component]
pub fn SlideOverlay(
    zones: Option<ZoneLayerState>,
    annotations: AnnotationStore,
    series_uid: String,
    view: Signal<Option<SlideLayerView>>,
    /// Measurement being drawn, points in base pixels.
    draft: Signal<Option<Annotation>>,
    /// Contour being drawn (CSS points) and whether it erases.
    contour: Signal<Option<ContourDraft>>,
    /// Text shown next to a measurement.
    label_of: Callback<Annotation, String>,
) -> impl IntoView {
    // Paths are rebuilt when the zones change, not when the camera moves.
    let paths = Memo::new(move |_| {
        let Some(zones) = &zones else {
            return Vec::new();
        };
        let active = zones.active().get();
        let (opacity, outline) = (zones.opacity().get(), zones.outline().get());
        zones.zones().with(|list| {
            list.iter()
                .filter(|z| z.visible && !z.geometry.is_empty())
                .map(|z| {
                    (
                        z.uid.clone(),
                        zone_path(z),
                        rgb(z.color),
                        active.as_deref() == Some(z.uid.as_str()),
                        opacity,
                        outline,
                    )
                })
                .collect::<Vec<_>>()
        })
    });
    let measurement = move |a: Annotation, v: &SlideLayerView, selected: bool, is_draft: bool| {
        let points: Vec<(f64, f64)> = a.points.iter().map(|p| v.to_css((p.x, p.y))).collect();
        let (lx, ly) = label_anchor(&a, &points);
        let label = label_of.run(a.clone());
        let handles = (selected || is_draft).then(|| {
            points
                .iter()
                .map(|p| view! { <circle class="handle" cx=p.0 cy=p.1 r="4" /> })
                .collect_view()
        });
        view! {
            <g
                class="annotation"
                class:selected=selected
                data-testid=if is_draft { "annotation-draft" } else { "annotation" }
                data-kind=format!("{:?}", a.kind)
            >
                {shape(&a, &points)}
                {handles}
                <text x=lx + 8.0 y=ly - 8.0 data-testid=if is_draft { "annotation-draft-label" } else { "annotation-label" }>
                    {label}
                </text>
            </g>
        }
        .into_any()
    };
    view! {
        <svg class="annotation-layer slide-layer" data-testid="slide-layer" xmlns="http://www.w3.org/2000/svg">
            <defs>
                <marker id="arrowhead" markerWidth="10" markerHeight="8" refX="9" refY="4" orient="auto">
                    <polygon points="0 0, 10 4, 0 8" />
                </marker>
            </defs>
            {move || {
                let v = view.get()?;
                Some(view! {
                    <g transform=v.transform()>
                        {paths
                            .get()
                            .into_iter()
                            .map(|(uid, d, color, active, opacity, outline)| {
                                view! {
                                    <path
                                        class="zone"
                                        class:active=active
                                        data-testid="zone"
                                        data-zone-uid=uid
                                        d=d
                                        fill=color.clone()
                                        fill-opacity=opacity
                                        fill-rule="evenodd"
                                        stroke=color
                                        stroke-opacity=if outline || active { 1.0 } else { 0.0 }
                                        stroke-width=if active { 2.5 } else { 1.5 }
                                        vector-effect="non-scaling-stroke"
                                    />
                                }
                            })
                            .collect_view()}
                    </g>
                })
            }}
            {move || {
                let (points, erase) = contour.get()?;
                let list = points
                    .iter()
                    .map(|p| format!("{:.1},{:.1}", p.0, p.1))
                    .collect::<Vec<_>>()
                    .join(" ");
                Some(view! {
                    <polygon class="contour-draft" class:erase=erase data-testid="contour-draft" points=list />
                })
            }}
            {
                let series_uid = series_uid.clone();
                move || {
                    let v = view.get()?;
                    let selected = annotations.selected.get();
                    let mut shapes: Vec<AnyView> = annotations
                        .list
                        .get()
                        .into_iter()
                        .filter(|a| a.series_uid == series_uid)
                        .map(|a| {
                            let is_selected = selected == Some(a.id);
                            measurement(a, &v, is_selected, false)
                        })
                        .collect();
                    if let Some(d) = draft.get() {
                        shapes.push(measurement(d, &v, false, true));
                    }
                    Some(shapes)
                }
            }
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_maps_base_pixels_to_css_pixels() {
        let mut camera = Camera2D::fit((3000, 2000), (600.0, 400.0), 1.0);
        camera.rotate_right();
        let v = SlideLayerView {
            camera,
            view: (600.0, 400.0),
            dpr: 2.0,
        };
        let m: Vec<f64> = v
            .transform()
            .trim_start_matches("matrix(")
            .trim_end_matches(')')
            .split(' ')
            .map(|x| x.parse().unwrap())
            .collect();
        let p = (1234.0, 567.0);
        let expected = v.to_css(p);
        let got = (
            m[0] * p.0 + m[2] * p.1 + m[4],
            m[1] * p.0 + m[3] * p.1 + m[5],
        );
        assert!((got.0 - expected.0).abs() < 1e-6 && (got.1 - expected.1).abs() < 1e-6);
    }

    #[test]
    fn zone_paths_close_every_ring() {
        let mut zone = Zone::new("Z", [1, 2, 3]);
        zone.geometry.0.push(Polygon {
            exterior: vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)],
            holes: vec![vec![(2.0, 2.0), (3.0, 2.0), (3.0, 3.0)]],
        });
        let d = zone_path(&zone);
        assert_eq!(d.matches('M').count(), 2);
        assert_eq!(d.matches('Z').count(), 2);
        assert!(d.starts_with("M0.00 0.00L10.00 0.00"));
    }
}
