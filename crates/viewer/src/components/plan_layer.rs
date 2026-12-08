//! SVG layer of the isocentres of the shown RT Plans: a target marker and
//! its label on the image that holds the isocentre (within half a slice),
//! and the central axis of each beam aimed at it projected on that image:
//! solid toward the source, dashed past the isocentre, all dashed for a beam
//! out of the image plane (couch turned, table top tilted); an arc as a
//! curve along its rotation between its first and last axes.

use leptos::prelude::*;
use oxideviewer_core::annotation::world_to_image;
use oxideviewer_core::geometry::{ImagePlane, Vec3};

use crate::components::annotation_layer::LayerView;
use crate::components::rt_layer::SectionKey;
use crate::plans::{BeamAxis, PlanMark, beam_color};

/// Radius of the marker, in CSS pixels.
const RADIUS_PX: f64 = 7.0;
/// Length of a drawn axis (CSS pixels): past the edges of any viewport.
const AXIS_PX: f64 = 4000.0;
/// Distance of a beam's label, and radius of an arc, from the isocentre.
const LABEL_PX: f64 = 120.0;
const ARC_PX: f64 = 80.0;
/// A beam whose axis leaves the image plane by more than ~10° is oblique.
const IN_PLANE_SIN: f64 = 0.17;

/// Unit vector, in CSS pixels, of the projection on the image of the
/// direction `d` from `iso`, through `css` (patient point → CSS pixels);
/// `None` for a direction along the image normal.
pub fn screen_direction(
    iso: Vec3,
    d: Vec3,
    css: impl Fn(Vec3) -> (f64, f64),
) -> Option<(f64, f64)> {
    let a = css(iso);
    let b = css(iso + d.scale(100.0));
    let (x, y) = (b.0 - a.0, b.1 - a.1);
    let n = (x * x + y * y).sqrt();
    (n > 1e-3).then(|| (x / n, y / n))
}

/// Angle of a CSS direction in degrees (0 to the right, 90 down).
fn degrees((x, y): (f64, f64)) -> String {
    format!("{:.0}", y.atan2(x).to_degrees())
}

fn line(from: (f64, f64), u: (f64, f64), length: f64) -> String {
    format!(
        "M{:.1} {:.1}L{:.1} {:.1}",
        from.0,
        from.1,
        from.0 + u.0 * length,
        from.1 + u.1 * length
    )
}

/// The SVG of one beam axis around the isocentre `iso` drawn at CSS `centre`.
fn beam_view(
    axis: &BeamAxis,
    colour: &'static str,
    iso: Vec3,
    centre: (f64, f64),
    normal: Vec3,
    css: &dyn Fn(Vec3) -> (f64, f64),
) -> Option<AnyView> {
    let units: Vec<(f64, f64)> = axis
        .directions
        .iter()
        .filter_map(|d| screen_direction(iso, *d, css))
        .collect();
    let first = *units.first()?;
    let last = *units.last()?;
    let oblique = axis
        .directions
        .iter()
        .any(|d| d.dot(normal).abs() > IN_PLANE_SIN);
    let name = axis.name.clone();
    if axis.arc {
        let mid = units[units.len() / 2];
        let curve = units
            .iter()
            .enumerate()
            .map(|(i, u)| {
                format!(
                    "{}{:.1} {:.1}",
                    if i == 0 { "M" } else { "L" },
                    centre.0 + u.0 * ARC_PX,
                    centre.1 + u.1 * ARC_PX
                )
            })
            .collect::<String>();
        let end = (centre.0 + last.0 * ARC_PX, centre.1 + last.1 * ARC_PX);
        return Some(
            view! {
                <g class="plan-beam" class:oblique=oblique class:selected=axis.selected data-selected=axis.selected.to_string() data-testid="plan-beam-axis" data-beam=name.clone() data-arc="true" data-angle=degrees(first) data-oblique=oblique.to_string() stroke=colour>
                    <path class="plan-beam-edge" d=line(centre, first, AXIS_PX) />
                    <path class="plan-beam-edge" d=line(centre, last, AXIS_PX) />
                    <path class="plan-beam-arc" data-testid="plan-beam-arc" d=curve />
                    <circle class="plan-beam-arc-end" cx=end.0 cy=end.1 r=3.0 fill=colour />
                    <text x=centre.0 + mid.0 * (ARC_PX + 14.0) y=centre.1 + mid.1 * (ARC_PX + 14.0) fill=colour>{axis.name.clone()}</text>
                </g>
            }
            .into_any(),
        );
    }
    Some(
        view! {
            <g class="plan-beam" class:oblique=oblique class:selected=axis.selected data-selected=axis.selected.to_string() data-testid="plan-beam-axis" data-beam=name.clone() data-arc="false" data-angle=degrees(first) data-oblique=oblique.to_string() stroke=colour>
                <path class="plan-beam-source" d=line(centre, first, AXIS_PX) />
                <path class="plan-beam-exit" d=line(centre, (-first.0, -first.1), AXIS_PX) />
                <text x=centre.0 + first.0 * LABEL_PX y=centre.1 + first.1 * LABEL_PX fill=colour>{axis.name.clone()}</text>
            </g>
        }
        .into_any(),
    )
}

/// Whether `p` lies on the slab of `plane`: within half its thickness
/// (half a millimetre at least).
pub fn on_plane(plane: &ImagePlane, p: Vec3) -> bool {
    let half = plane.slice_thickness.filter(|t| *t > 0.0).unwrap_or(1.0) / 2.0;
    (p - plane.position).dot(plane.normal()).abs() <= half.max(0.5)
}

#[component]
pub fn PlanLayer(
    marks: Signal<Vec<PlanMark>>,
    key: Signal<Option<SectionKey>>,
    view: Signal<Option<LayerView>>,
) -> impl IntoView {
    let drawn = move || {
        let plane = key.with(|k| k.as_ref().map(|k| k.plane))?;
        let v = view.get()?;
        Some(
            marks
                .get()
                .into_iter()
                .filter(|m| on_plane(&plane, m.position))
                .map(|m| {
                    let css = |w: Vec3| v.image_to_css(world_to_image(Some(&plane), w));
                    let (x, y) = css(m.position);
                    let r = RADIUS_PX;
                    let beams = m
                        .axes
                        .iter()
                        .filter_map(|axis| {
                            beam_view(
                                axis,
                                beam_color(axis.rank),
                                m.position,
                                (x, y),
                                plane.normal(),
                                &css,
                            )
                        })
                        .collect_view();
                    view! {
                        {beams}
                        <g class="plan-iso-mark" data-testid="plan-iso-mark">
                            <title>{m.beams.clone()}</title>
                            <circle cx=x cy=y r=r />
                            <path d=format!(
                                "M{:.1} {y:.1}L{:.1} {y:.1}M{x:.1} {:.1}L{x:.1} {:.1}",
                                x - 2.0 * r, x + 2.0 * r, y - 2.0 * r, y + 2.0 * r
                            ) />
                            <text x=x - r - 4.0 y=y + r + 12.0 text-anchor="end">{m.label.clone()}</text>
                        </g>
                    }
                })
                .collect_view(),
        )
    };
    view! {
        <svg
            class="plan-layer"
            data-testid="plan-layer"
            xmlns="http://www.w3.org/2000/svg"
            data-marks=move || marks.with(Vec::len).to_string()
        >
            {drawn}
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axes_project_on_the_screen() {
        // An axial image, 2 CSS pixels per mm, y down.
        let css = |w: Vec3| (2.0 * w.x, 2.0 * w.y);
        let iso = Vec3::new(10.0, 0.0, 64.0);
        assert_eq!(
            screen_direction(iso, Vec3::new(0.0, -1.0, 0.0), css),
            Some((0.0, -1.0))
        );
        assert_eq!(
            screen_direction(iso, Vec3::new(1.0, 0.0, 0.0), css),
            Some((1.0, 0.0))
        );
        assert_eq!(screen_direction(iso, Vec3::new(0.0, 0.0, 1.0), css), None);
        assert_eq!(degrees((0.0, -1.0)), "-90");
    }

    #[test]
    fn marks_sit_on_the_slab_of_their_slice() {
        let plane = ImagePlane {
            position: Vec3::new(0.0, 0.0, 64.0),
            row_cosines: Vec3::new(1.0, 0.0, 0.0),
            col_cosines: Vec3::new(0.0, 1.0, 0.0),
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: Some(2.0),
        };
        assert!(on_plane(&plane, Vec3::new(10.0, 5.0, 64.9)));
        assert!(!on_plane(&plane, Vec3::new(0.0, 0.0, 65.5)));
        let thin = ImagePlane {
            slice_thickness: None,
            ..plane
        };
        assert!(on_plane(&thin, Vec3::new(0.0, 0.0, 64.4)));
        assert!(!on_plane(&thin, Vec3::new(0.0, 0.0, 64.6)));
    }
}
