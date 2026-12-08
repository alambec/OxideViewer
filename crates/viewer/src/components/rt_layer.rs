//! SVG layer of the RT structures over the canvas: the section of each shown
//! structure by the displayed image, under the segmentations' canvas and
//! above nothing interactive (`pointer-events: none`).
//!
//! Sections are computed once per (structure set, series, slice) and kept;
//! the paths sit in a group transformed by the camera, so that zooming and
//! panning rebuild nothing.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::geometry::ImagePlane;
use oxideviewer_core::rtstruct::{RoiSection, RoiStatus, section, section_area_mm2};
use oxideviewer_core::zone::{MultiPolygon, Point};

use crate::components::annotation_layer::LayerView;
use crate::components::slide_overlay::{affine_matrix, polygon_path};
use crate::render::PlaneKey;
use crate::rtstruct::{RtSettings, StructureSet};

/// Sections kept per viewport.
const CACHE_ENTRIES: usize = 64;
/// Half size of a point marker, in CSS pixels.
const MARKER_PX: f64 = 5.0;
/// Distance to a contour, in CSS pixels, within which the pointer is on it.
pub const HIT_TOLERANCE_PX: f64 = 4.0;
/// Offset of the hover label from the pointer, in CSS pixels.
const HOVER_OFFSET_PX: f64 = 14.0;

/// The displayed image, as far as sections are concerned.
#[derive(Debug, Clone, PartialEq)]
pub struct SectionKey {
    pub series_uid: String,
    pub slice: usize,
    pub plane: ImagePlane,
    /// Columns and rows of the image.
    pub size: (u32, u32),
}

impl SectionKey {
    /// The geometry of the image (`PlaneKey`): what its overlays are cached by.
    pub fn plane_key(&self) -> PlaneKey {
        PlaneKey::new(&self.plane, self.size)
    }
}

/// The sections of every structure of a set on one image.
pub type Sections = Arc<Vec<(i32, RoiSection)>>;

/// Every structure set of a viewport with its sections on the shown image.
pub type Drawn = Vec<(StructureSet, Sections)>;

/// The sections of the structure sets on a viewport's image, computed once
/// per (set, series, slice, size) and kept (`Copy`, created by the
/// `Viewport` so that it can test what lies under the pointer).
#[derive(Clone, Copy)]
pub struct RtSections {
    pub drawn: Memo<Drawn>,
    /// How many section sets were computed (`data-sections-computed`).
    computed: RwSignal<usize>,
}

impl RtSections {
    pub fn new(sets: Signal<Vec<StructureSet>>, key: Signal<Option<SectionKey>>) -> RtSections {
        // By geometry, not by slice: a turned MPR plane keeps its indices (BF-04).
        type CacheKey = (String, String, PlaneKey);
        let cache: StoredValue<(HashMap<CacheKey, Sections>, VecDeque<CacheKey>)> =
            StoredValue::new((HashMap::new(), VecDeque::new()));
        let computed = RwSignal::new(0usize);
        let drawn = Memo::new(move |_| -> Drawn {
            let Some(key) = key.get() else {
                return Vec::new();
            };
            sets.get()
                .into_iter()
                .map(|set| {
                    let id = (set.sop_uid.clone(), key.series_uid.clone(), key.plane_key());
                    let hit = cache.with_value(|(map, _)| map.get(&id).cloned());
                    let sections = hit.unwrap_or_else(|| {
                        let sections: Sections = Arc::new(
                            set.geometry
                                .rois
                                .iter()
                                .filter(|r| r.status == RoiStatus::Shown)
                                .map(|r| (r.number, section(r, &key.plane, key.size)))
                                .collect(),
                        );
                        computed.update_untracked(|n| *n += 1);
                        cache.update_value(|(map, order)| {
                            if order.len() >= CACHE_ENTRIES
                                && let Some(old) = order.pop_front()
                            {
                                map.remove(&old);
                            }
                            order.push_back(id.clone());
                            map.insert(id, sections.clone());
                        });
                        sections
                    });
                    (set, sections)
                })
                .collect()
        });
        RtSections { drawn, computed }
    }
}

/// The structure under the pointer.
#[derive(Debug, Clone, PartialEq)]
pub struct RtHover {
    /// SOP Instance UID of its structure set.
    pub set: String,
    pub roi: i32,
    pub name: String,
    pub color: [u8; 3],
    /// The pointer, in CSS pixels of the viewport.
    pub at: (f64, f64),
}

/// Squared distance from `p` to the segment `a`–`b`.
fn distance2_to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (x, y) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    x * x + y * y
}

/// Smallest distance, in CSS pixels, from `at` to what a section draws:
/// the edges of its regions (outer rings and holes, not their inside), its
/// open contours and its point markers.
fn distance_to_section(
    s: &RoiSection,
    to_css: &impl Fn(Point) -> (f64, f64),
    at: (f64, f64),
) -> f64 {
    let mut best = f64::INFINITY;
    let mut along = |points: &[Point], closed: bool| {
        let css: Vec<(f64, f64)> = points.iter().map(|&p| to_css(p)).collect();
        let n = css.len();
        if n == 1 {
            best = best.min(distance2_to_segment(at, css[0], css[0]));
        }
        let edges = if closed { n } else { n.saturating_sub(1) };
        for i in 0..edges {
            best = best.min(distance2_to_segment(at, css[i], css[(i + 1) % n]));
        }
    };
    for polygon in &s.fill.0 {
        along(&polygon.exterior, true);
        for hole in &polygon.holes {
            along(hole, true);
        }
    }
    for line in &s.lines {
        along(line, false);
    }
    let mut best = best.sqrt();
    for &p in &s.points {
        let (x, y) = to_css(p);
        // The cross of the marker counts as a disc of its half size.
        let d = ((x - at.0).powi(2) + (y - at.1).powi(2)).sqrt() - MARKER_PX;
        best = best.min(d.max(0.0));
    }
    best
}

/// Index of the section whose contour is nearest to `at` (CSS pixels),
/// within `tolerance`; `to_css` maps image points to CSS pixels.
pub fn hit_structure(
    sections: &[&RoiSection],
    to_css: impl Fn(Point) -> (f64, f64),
    at: (f64, f64),
    tolerance: f64,
) -> Option<usize> {
    sections
        .iter()
        .enumerate()
        .map(|(i, s)| (i, distance_to_section(s, &to_css, at)))
        .filter(|(_, d)| *d <= tolerance)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// Tracked (the hidden structures): the shown structure whose contour is
/// under `at`, among `drawn`.
pub fn hover_at(drawn: &Drawn, view: &LayerView, at: (f64, f64)) -> Option<RtHover> {
    let mut found: Vec<(&StructureSet, i32, &RoiSection)> = Vec::new();
    for (set, sections) in drawn {
        for (roi, s) in sections.iter() {
            if !s.is_empty() && set.is_shown(*roi) {
                found.push((set, *roi, s));
            }
        }
    }
    let list: Vec<&RoiSection> = found.iter().map(|(_, _, s)| *s).collect();
    let i = hit_structure(&list, |p| view.image_to_css(p), at, HIT_TOLERANCE_PX)?;
    let (set, roi, _) = found[i];
    let g = set.geometry.roi(roi)?;
    Some(RtHover {
        set: set.sop_uid.clone(),
        roi,
        name: g.name.clone(),
        color: g.color,
        at,
    })
}

/// SVG path of a multipolygon (even-odd).
pub fn svg_path(m: &MultiPolygon) -> String {
    let mut out = String::new();
    for p in &m.0 {
        polygon_path(p, &mut out);
    }
    out
}

fn points_attr(points: &[Point]) -> String {
    points
        .iter()
        .map(|(x, y)| format!("{x:.2},{y:.2}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Numbers of the structures drawn: shown and not empty on the image.
fn drawn_numbers(drawn: &[(StructureSet, Sections)]) -> String {
    let mut numbers: Vec<i32> = drawn
        .iter()
        .flat_map(|(set, sections)| {
            sections
                .iter()
                .filter(|(roi, s)| !s.is_empty() && set.is_shown(*roi))
                .map(|(roi, _)| *roi)
                .collect::<Vec<_>>()
        })
        .collect();
    numbers.sort_unstable();
    numbers.dedup();
    numbers
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

#[component]
pub fn RtLayer(
    /// Sections of the structure sets drawn on the viewport's series (its
    /// source series for an MPR plane).
    sections: RtSections,
    /// The displayed image.
    key: Signal<Option<SectionKey>>,
    /// Camera of the viewport.
    view: Signal<Option<LayerView>>,
    settings: Signal<RtSettings>,
    /// The structure under the pointer: its contour thickens and its name
    /// follows the pointer.
    hovered: Signal<Option<RtHover>>,
    /// Exposes how many sections were computed (`data-sections-computed`).
    #[prop(optional)]
    debug: bool,
) -> impl IntoView {
    let RtSections { drawn, computed } = sections;
    let is_hovered = move |set: &str, roi: i32| {
        hovered.with(|h| h.as_ref().is_some_and(|h| h.roi == roi && h.set == set))
    };

    let transform = move || view.with(|v| v.as_ref().map(|v| affine_matrix(|p| v.image_to_css(p))));
    let plane = move || key.with(|k| k.as_ref().map(|k| k.plane));

    let paths = move || {
        let opacity = settings.get().fill_opacity;
        let plane = plane();
        drawn
            .get()
            .into_iter()
            .flat_map(|(set, sections)| {
                let set_for_rows = set.clone();
                sections
                    .iter()
                    .filter(|(roi, s)| !s.fill.is_empty() && set_for_rows.is_shown(*roi))
                    .filter_map(|(roi, s)| {
                        let g = set.geometry.roi(*roi)?;
                        let colour = hex(g.color);
                        let roi = *roi;
                        let selected = set.selected;
                        let area = plane.map(|p| format!("{:.1}", section_area_mm2(s, &p)));
                        let sop = set.sop_uid.clone();
                        Some(view! {
                            <path
                                class="rt-roi"
                                class:selected=move || selected.get() == Some(roi)
                                class:hovered=move || is_hovered(&sop, roi)
                                data-testid="rt-roi"
                                data-roi=roi
                                data-set=set.sop_uid.clone()
                                data-name=g.name.clone()
                                data-area-mm2=area
                                data-selected=move || (selected.get() == Some(roi)).to_string()
                                d=svg_path(&s.fill)
                                fill=colour.clone()
                                fill-opacity=opacity
                                fill-rule="evenodd"
                                stroke=colour
                                vector-effect="non-scaling-stroke"
                            />
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect_view()
    };
    let lines = move || {
        drawn
            .get()
            .into_iter()
            .flat_map(|(set, sections)| {
                sections
                    .iter()
                    .filter(|(roi, _)| set.is_shown(*roi))
                    .flat_map(|(roi, s)| {
                        let colour = set
                            .geometry
                            .roi(*roi)
                            .map(|g| hex(g.color))
                            .unwrap_or_default();
                        let roi = *roi;
                        let sop = set.sop_uid.clone();
                        s.lines
                            .iter()
                            .map(|line| {
                                let sop = sop.clone();
                                view! {
                                    <polyline
                                        class="rt-line"
                                        class:hovered=move || is_hovered(&sop, roi)
                                        data-testid="rt-line"
                                        data-roi=roi
                                        points=points_attr(line)
                                        fill="none"
                                        stroke=colour.clone()
                                        vector-effect="non-scaling-stroke"
                                    />
                                }
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            })
            .collect_view()
    };
    // Point markers keep their size on screen: drawn in CSS pixels.
    let markers = move || {
        let v = view.get()?;
        Some(
            drawn
                .get()
                .into_iter()
                .flat_map(|(set, sections)| {
                    sections
                        .iter()
                        .filter(|(roi, _)| set.is_shown(*roi))
                        .flat_map(|(roi, s)| {
                            let colour = set.geometry.roi(*roi).map(|g| hex(g.color)).unwrap_or_default();
                            let roi = *roi;
                            let sop = set.sop_uid.clone();
                            s.points
                                .iter()
                                .map(|&p| {
                                    let (x, y) = v.image_to_css(p);
                                    let m = MARKER_PX;
                                    let sop = sop.clone();
                                    view! {
                                        <path
                                            class="rt-point"
                                            class:hovered=move || is_hovered(&sop, roi)
                                            data-testid="rt-point"
                                            data-roi=roi
                                            d=format!("M{:.1} {:.1}L{:.1} {:.1}M{:.1} {:.1}L{:.1} {:.1}", x - m, y, x + m, y, x, y - m, x, y + m)
                                            stroke=colour.clone()
                                        />
                                    }
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>()
                })
                .collect_view(),
        )
    };

    view! {
        <svg
            class="rt-layer"
            data-testid="rt-layer"
            xmlns="http://www.w3.org/2000/svg"
            data-rois=move || drawn.with(|d| drawn_numbers(d))
            data-sections-computed=move || {
                // Read when the sections change, not on every computation.
                drawn.track();
                debug.then(|| computed.get_untracked().to_string())
            }
        >
            <g transform=transform>{paths}{lines}</g>
            {markers}
        </svg>
        {move || hovered.get().map(|h| {
            let (x, y) = h.at;
            view! {
                <div
                    class="rt-hover"
                    data-testid="rt-hover"
                    data-roi=h.roi
                    data-set=h.set.clone()
                    style=format!("left: {:.1}px; top: {:.1}px", x + HOVER_OFFSET_PX, y + HOVER_OFFSET_PX)
                >
                    <span class="legend-swatch" style=format!("background: {}", hex(h.color))></span>
                    <span>{h.name.clone()}</span>
                </div>
            }
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::zone::rect;

    #[test]
    fn svg_path_of_a_square_with_a_hole() {
        let mut p = rect(0.0, 0.0, 4.0, 4.0);
        p.holes.push(rect(1.0, 1.0, 2.0, 2.0).exterior);
        let path = svg_path(&MultiPolygon(vec![p]));
        assert_eq!(
            path,
            "M0.00 0.00L4.00 0.00L4.00 4.00L0.00 4.00ZM1.00 1.00L2.00 1.00L2.00 2.00L1.00 2.00Z"
        );
    }

    fn square(x0: f64, y0: f64, side: f64) -> RoiSection {
        RoiSection {
            fill: MultiPolygon(vec![rect(x0, y0, x0 + side, y0 + side)]),
            ..RoiSection::default()
        }
    }

    #[test]
    fn a_contour_is_hit_on_its_edge_not_inside() {
        let body = square(0.0, 0.0, 100.0);
        let list = [&body];
        let id = |p: Point| p;
        assert_eq!(hit_structure(&list, id, (100.0, 50.0), 4.0), Some(0));
        assert_eq!(hit_structure(&list, id, (103.5, 50.0), 4.0), Some(0));
        assert_eq!(hit_structure(&list, id, (50.0, 50.0), 4.0), None);
        assert_eq!(hit_structure(&list, id, (105.0, 50.0), 4.0), None);
    }

    #[test]
    fn the_nearest_contour_wins() {
        let body = square(0.0, 0.0, 100.0);
        let target = square(40.0, 40.0, 20.0);
        let list = [&body, &target];
        let id = |p: Point| p;
        assert_eq!(hit_structure(&list, id, (61.0, 50.0), 4.0), Some(1));
        assert_eq!(hit_structure(&list, id, (98.0, 50.0), 4.0), Some(0));
    }

    #[test]
    fn holes_lines_and_points_are_hit_too() {
        let mut ring = square(0.0, 0.0, 40.0);
        ring.fill.0[0]
            .holes
            .push(rect(10.0, 10.0, 30.0, 30.0).exterior);
        let line = RoiSection {
            lines: vec![vec![(0.0, 100.0), (50.0, 100.0)]],
            ..RoiSection::default()
        };
        let point = RoiSection {
            points: vec![(200.0, 200.0)],
            ..RoiSection::default()
        };
        let list = [&ring, &line, &point];
        let id = |p: Point| p;
        // The edge of the hole.
        assert_eq!(hit_structure(&list, id, (20.0, 11.0), 4.0), Some(0));
        // An open line is not closed back to its start.
        assert_eq!(hit_structure(&list, id, (25.0, 102.0), 4.0), Some(1));
        assert_eq!(hit_structure(&list, id, (25.0, 75.0), 4.0), None);
        // A point counts as its marker.
        assert_eq!(hit_structure(&list, id, (207.0, 200.0), 4.0), Some(2));
        assert_eq!(hit_structure(&list, id, (210.0, 200.0), 4.0), None);
    }

    #[test]
    fn distances_are_measured_after_the_camera() {
        // Zoomed ×4: 1 image pixel away is 4 CSS pixels away.
        let target = square(10.0, 10.0, 10.0);
        let list = [&target];
        let zoom = |(x, y): Point| (4.0 * x, 4.0 * y);
        assert_eq!(hit_structure(&list, zoom, (84.0, 60.0), 4.0), Some(0));
        assert_eq!(hit_structure(&list, zoom, (86.0, 60.0), 4.0), None);
    }

    #[test]
    fn affine_matrix_maps_image_corners_to_css() {
        // A quarter turn, a scale of 2 and an offset.
        let map = |(x, y): (f64, f64)| (10.0 - 2.0 * y, 5.0 + 2.0 * x);
        assert_eq!(affine_matrix(map), "matrix(0 2 -2 0 10 5)");
    }
}
