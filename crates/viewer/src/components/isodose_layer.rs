//! SVG layer of the isodose lines over the canvas: the lines of the visible
//! levels of a dose on the displayed image, above the segmentations'
//! canvas, under the RT structures (`pointer-events: none`).
//!
//! Lines are computed once per (dose instance, series, slice, levels) and
//! kept; the paths sit in a group transformed by the camera, so that
//! zooming and panning rebuild nothing.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::isodose::{
    IsoPath, IsodoseSlice, Isoline, error_color, isodose_color, isolines,
};

use crate::components::annotation_layer::LayerView;
use crate::components::rt_layer::SectionKey;
use crate::components::slide_overlay::affine_matrix;
use crate::dose::{DoseVolume, format_percent};
use crate::render::PlaneKey;

/// Line sets kept per viewport.
const CACHE_ENTRIES: usize = 32;
/// Font size of the level labels, CSS pixels (as `.isodose-label`).
const LABEL_FONT_PX: f64 = 11.0;
/// Width of one character of a label, CSS pixels (an upper bound for digits).
const LABEL_CHAR_PX: f64 = 6.5;
/// Room around the text of a label, CSS pixels.
const LABEL_PAD_PX: f64 = 2.0;
/// Distance between two candidate places along a line, CSS pixels.
const LABEL_STEP_PX: f64 = 16.0;
/// Distance between two points of a line that a label must not cover, CSS
/// pixels.
const LABEL_OBSTACLE_STEP_PX: f64 = 3.0;

/// (dose instance, series, image geometry, levels): by geometry, not by slice (BF-04).
type CacheKey = (String, String, PlaneKey, Vec<u64>);
/// Line sets by key, oldest first.
type LineCache = (HashMap<CacheKey, Arc<IsodoseSlice>>, VecDeque<CacheKey>);
/// Levels `(percent, dose)` and their lines on the shown image.
type Drawn = (Vec<(f64, f64)>, Arc<IsodoseSlice>);

/// What the lines are drawn from: a dose volume and its visible levels.
#[derive(Debug, Clone)]
pub struct IsodoseSource {
    /// SOP Instance UID of the dose.
    pub instance: String,
    pub volume: Arc<DoseVolume>,
    /// `(percent, dose)` of the visible levels, highest first (signed, on
    /// both sides, for a dose error).
    pub levels: Vec<(f64, f64)>,
    /// A dose error: lines coloured by `isodose::error_color`.
    pub error: bool,
    /// The text written on each line (`dose::line_label`), in the order of
    /// `levels`; empty: no labels.
    pub labels: Vec<String>,
}

impl PartialEq for IsodoseSource {
    fn eq(&self, other: &Self) -> bool {
        self.instance == other.instance
            && Arc::ptr_eq(&self.volume, &other.volume)
            && self.levels == other.levels
            && self.error == other.error
            && self.labels == other.labels
    }
}

/// The pieces of one line in CSS pixels: points, and whether it is closed.
pub type CssLine = Vec<(Vec<(f64, f64)>, bool)>;

/// Size `(width, height)` of the box of a label, CSS pixels.
pub fn label_size(text: &str) -> (f64, f64) {
    (
        text.chars().count() as f64 * LABEL_CHAR_PX + 2.0 * LABEL_PAD_PX,
        LABEL_FONT_PX + 2.0 * LABEL_PAD_PX,
    )
}

/// Points every `step` along a piece of line (its first point included).
fn along(points: &[(f64, f64)], closed: bool, step: f64, out: &mut Vec<(f64, f64)>) {
    let Some(&first) = points.first() else {
        return;
    };
    out.push(first);
    let mut since = 0.0;
    let next = points.iter().skip(1).chain(closed.then_some(&first));
    let mut from = first;
    for &to in next {
        let length = (to.0 - from.0).hypot(to.1 - from.1);
        let mut at = step - since;
        while at <= length {
            let t = at / length;
            out.push((from.0 + t * (to.0 - from.0), from.1 + t * (to.1 - from.1)));
            at += step;
        }
        since = (since + length) % step;
        from = to;
    }
    // Back at the start of a closed line: not twice.
    if closed
        && out.len() > 1
        && out
            .last()
            .is_some_and(|l| (l.0 - first.0).hypot(l.1 - first.1) < 1e-6)
    {
        out.pop();
    }
}

/// Box `(x0, y0, x1, y1)` of a label of size `(w, h)` centred on `at`.
fn label_box((x, y): (f64, f64), (w, h): (f64, f64)) -> (f64, f64, f64, f64) {
    (x - w / 2.0, y - h / 2.0, x + w / 2.0, y + h / 2.0)
}

/// Where the label of each line goes (the centre of its box), CSS pixels.
/// Lines are taken in order (highest level first); each takes, among the
/// places along its pieces, rightmost first, the first whose box of
/// `sizes[i]` lies within `bounds` (width, height), overlaps no label
/// already placed and covers no other line, else the first that only
/// meets the first two conditions. `None` when no place fits (never two
/// labels on each other), or when the line is smaller than its label in
/// both directions (the label would hide it; the legend names it).
pub fn place_labels(
    lines: &[CssLine],
    sizes: &[(f64, f64)],
    bounds: (f64, f64),
) -> Vec<Option<(f64, f64)>> {
    // Points of every line, `LABEL_OBSTACLE_STEP_PX` apart, sorted by x.
    let mut obstacles: Vec<(f64, f64, usize)> = Vec::new();
    for (i, pieces) in lines.iter().enumerate() {
        let mut points = Vec::new();
        for (piece, closed) in pieces {
            along(piece, *closed, LABEL_OBSTACLE_STEP_PX, &mut points);
            points.extend(piece.iter().copied());
        }
        obstacles.extend(points.into_iter().map(|(x, y)| (x, y, i)));
    }
    obstacles.sort_by(|a, b| a.0.total_cmp(&b.0));
    let covers_another = |line: usize, (x0, y0, x1, y1): (f64, f64, f64, f64)| {
        let from = obstacles.partition_point(|o| o.0 < x0);
        obstacles[from..]
            .iter()
            .take_while(|o| o.0 <= x1)
            .any(|&(_, y, i)| i != line && y >= y0 && y <= y1)
    };
    let mut placed: Vec<(f64, f64, f64, f64)> = Vec::new();
    lines
        .iter()
        .zip(sizes)
        .enumerate()
        .map(|(line, (pieces, &size))| {
            let (lo, hi) = pieces.iter().flat_map(|(p, _)| p).fold(
                ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)),
                |(lo, hi), &(x, y)| ((lo.0.min(x), lo.1.min(y)), (hi.0.max(x), hi.1.max(y))),
            );
            if hi.0 - lo.0 < size.0 && hi.1 - lo.1 < size.0 {
                return None;
            }
            let mut places = Vec::new();
            for (points, closed) in pieces {
                along(points, *closed, LABEL_STEP_PX, &mut places);
            }
            places.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.total_cmp(&b.1)));
            let free = |&at: &(f64, f64)| {
                let (x0, y0, x1, y1) = label_box(at, size);
                x0 >= 0.0
                    && y0 >= 0.0
                    && x1 <= bounds.0
                    && y1 <= bounds.1
                    && placed
                        .iter()
                        .all(|&(a0, b0, a1, b1)| x1 <= a0 || a1 <= x0 || y1 <= b0 || b1 <= y0)
            };
            let at = places
                .iter()
                .copied()
                .find(|at| free(at) && !covers_another(line, label_box(*at, size)))
                .or_else(|| places.iter().copied().find(free))?;
            placed.push(label_box(at, size));
            Some(at)
        })
        .collect()
}

/// SVG path of the drawn pieces of a line.
pub fn iso_path(paths: &[IsoPath]) -> String {
    let mut out = String::new();
    for p in paths {
        for (i, (x, y)) in p.points.iter().enumerate() {
            out.push_str(&format!("{}{x:.2} {y:.2}", if i == 0 { 'M' } else { 'L' }));
        }
        if p.closed && !p.points.is_empty() {
            out.push('Z');
        }
    }
    out
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

#[component]
pub fn IsodoseLayer(
    /// Index of the viewport (unique ids).
    index: usize,
    /// The dose and its levels; `None`: nothing drawn.
    source: Signal<Option<IsodoseSource>>,
    /// The displayed image.
    key: Signal<Option<SectionKey>>,
    /// Camera of the viewport.
    view: Signal<Option<LayerView>>,
    /// Exposes how many line sets were computed (`data-lines-computed`).
    #[prop(optional)]
    debug: bool,
) -> impl IntoView {
    let cache: StoredValue<LineCache> = StoredValue::new((HashMap::new(), VecDeque::new()));
    let computed = RwSignal::new(0usize);

    let drawn = Memo::new(move |_| -> Option<Drawn> {
        let key = key.get()?;
        let source = source.get()?;
        let id = (
            source.instance.clone(),
            key.series_uid.clone(),
            key.plane_key(),
            source.levels.iter().map(|(_, gy)| gy.to_bits()).collect(),
        );
        let hit = cache.with_value(|(map, _)| map.get(&id).cloned());
        let lines = hit.unwrap_or_else(|| {
            let thresholds: Vec<f64> = source.levels.iter().map(|(_, gy)| *gy).collect();
            let lines = Arc::new(isolines(
                &source.volume.volume,
                &key.plane,
                key.size,
                &thresholds,
            ));
            computed.update_untracked(|n| *n += 1);
            cache.update_value(|(map, order)| {
                if order.len() >= CACHE_ENTRIES
                    && let Some(old) = order.pop_front()
                {
                    map.remove(&old);
                }
                order.push_back(id.clone());
                map.insert(id, lines.clone());
            });
            lines
        });
        Some((source.levels, lines))
    });

    let transform = move || view.with(|v| v.as_ref().map(|v| affine_matrix(|p| v.image_to_css(p))));
    let clip_id = format!("isodose-clip-{index}");
    let clip_rect = move || {
        key.with(|k| {
            k.as_ref().map(|k| {
                view! { <rect x="0" y="0" width=k.size.0 height=k.size.1 /> }
            })
        })
    };
    let drawn_levels = move || {
        drawn.with(|d| {
            d.as_ref()
                .map(|(levels, lines)| {
                    levels
                        .iter()
                        .zip(&lines.lines)
                        .filter(|(_, line)| !line.paths.is_empty())
                        .map(|((p, _), _)| format_percent(*p))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default()
        })
    };
    let paths = move || {
        let error = source.with(|s| s.as_ref().is_some_and(|s| s.error));
        drawn.get().map(|(levels, lines)| {
            levels
                .iter()
                .zip(&lines.lines)
                .filter(|(_, line)| !line.paths.is_empty())
                .map(|((percent, gy), line)| {
                    let colour = hex(if error {
                        error_color(*percent)
                    } else {
                        isodose_color(*percent)
                    });
                    view! {
                        <path
                            class="isodose"
                            data-testid="isodose"
                            data-level=format_percent(*percent)
                            data-gy=format!("{gy:.2}")
                            data-area-mm2=format!("{:.1}", line.area_mm2)
                            data-closed=line.paths.iter().all(|p| p.closed).to_string()
                            d=iso_path(&line.paths)
                            fill="none"
                            stroke=colour
                            vector-effect="non-scaling-stroke"
                        />
                    }
                })
                .collect_view()
        })
    };
    // Level labels, in CSS pixels (they keep their size on screen): placed
    // again when the camera moves, the lines themselves are kept.
    let labels = move || {
        let v = view.get()?;
        let texts = source.with(|s| s.as_ref().map(|s| s.labels.clone()))?;
        if texts.is_empty() {
            return None;
        }
        let error = source.with(|s| s.as_ref().is_some_and(|s| s.error));
        let (levels, lines) = drawn.get()?;
        let shown: Vec<(f64, &Isoline, &String)> = levels
            .iter()
            .zip(&lines.lines)
            .zip(&texts)
            .filter(|((_, line), _)| !line.paths.is_empty())
            .map(|(((percent, _), line), text)| (*percent, line, text))
            .collect();
        let pieces: Vec<CssLine> = shown
            .iter()
            .map(|(_, line, _)| {
                line.paths
                    .iter()
                    .map(|p| {
                        (
                            p.points.iter().map(|&q| v.image_to_css(q)).collect(),
                            p.closed,
                        )
                    })
                    .collect()
            })
            .collect();
        let sizes: Vec<(f64, f64)> = shown.iter().map(|(_, _, t)| label_size(t)).collect();
        let bounds = (v.size.0 / v.dpr, v.size.1 / v.dpr);
        let at = place_labels(&pieces, &sizes, bounds);
        Some(
            shown
                .iter()
                .zip(at)
                .filter_map(|((percent, _, text), at)| {
                    let (x, y) = at?;
                    let colour = hex(if error {
                        error_color(*percent)
                    } else {
                        isodose_color(*percent)
                    });
                    Some(view! {
                        <text
                            class="isodose-label"
                            data-testid="isodose-label"
                            data-level=format_percent(*percent)
                            x=format!("{x:.1}")
                            y=format!("{y:.1}")
                            fill=colour
                        >
                            {(*text).clone()}
                        </text>
                    })
                })
                .collect_view(),
        )
    };
    let clip_url = format!("url(#{clip_id})");
    view! {
        <svg
            class="isodose-layer"
            data-testid="isodose-layer"
            xmlns="http://www.w3.org/2000/svg"
            data-levels=drawn_levels
            data-lines-computed=move || {
                // Read when the lines change, not on every computation.
                drawn.track();
                debug.then(|| computed.get_untracked().to_string())
            }
        >
            <g transform=transform>
                <clipPath id=clip_id>{clip_rect}</clipPath>
                <g clip-path=clip_url>{paths}</g>
            </g>
            {labels}
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f64, y0: f64, side: f64) -> CssLine {
        vec![(
            vec![
                (x0, y0),
                (x0 + side, y0),
                (x0 + side, y0 + side),
                (x0, y0 + side),
            ],
            true,
        )]
    }

    #[test]
    fn places_are_taken_every_step_around_a_closed_line() {
        let mut out = Vec::new();
        along(&square(0.0, 0.0, 32.0)[0].0, true, 16.0, &mut out);
        // 128 px around: 8 places, the first point not repeated at the end.
        assert_eq!(out.len(), 8);
        assert_eq!(out[1], (16.0, 0.0));
        assert_eq!(out[3], (32.0, 16.0));
        let mut open = Vec::new();
        along(&[(0.0, 0.0), (40.0, 0.0)], false, 16.0, &mut open);
        assert_eq!(open, [(0.0, 0.0), (16.0, 0.0), (32.0, 0.0)]);
    }

    #[test]
    fn each_line_gets_its_label_on_its_right_side() {
        let lines = [square(100.0, 100.0, 100.0), square(20.0, 20.0, 260.0)];
        let sizes = [label_size("95 %"), label_size("50 %")];
        let at = place_labels(&lines, &sizes, (400.0, 400.0));
        let first = at[0].unwrap();
        assert_eq!(first.0, 200.0);
        assert_eq!(at[1].unwrap().0, 280.0);
    }

    #[test]
    fn labels_never_overlap() {
        // Two close lines: the second label moves along its line.
        let lines = [square(100.0, 100.0, 100.0), square(98.0, 98.0, 104.0)];
        let size = label_size("57.0 Gy");
        let at = place_labels(&lines, &[size, size], (400.0, 400.0));
        let (a, b) = (at[0].unwrap(), at[1].unwrap());
        let apart = (a.0 - b.0).abs() >= size.0 || (a.1 - b.1).abs() >= size.1;
        assert!(apart, "{a:?} {b:?}");
    }

    #[test]
    fn a_label_avoids_the_other_lines() {
        // The rightmost places of the inner line would put the label across
        // the outer one, 20 px away: it moves along its line, to the first
        // place whose box covers no other line.
        let lines = [square(100.0, 100.0, 100.0), square(80.0, 80.0, 140.0)];
        let size = label_size("60.0 Gy");
        let at = place_labels(&lines, &[size, size], (400.0, 400.0));
        assert_eq!(at[0], Some((192.0, 200.0)));
        // With no such place, the first free one all the same.
        let lines = [square(100.0, 100.0, 100.0), square(94.0, 94.0, 112.0)];
        let at = place_labels(&lines, &[size, size], (400.0, 400.0));
        assert_eq!(at[0], Some((200.0, 112.0)));
    }

    #[test]
    fn a_line_smaller_than_its_label_is_not_labelled() {
        let lines = [square(100.0, 100.0, 20.0), square(50.0, 50.0, 200.0)];
        let size = label_size("64.2 Gy");
        let at = place_labels(&lines, &[size, size], (400.0, 400.0));
        assert_eq!(at[0], None);
        assert!(at[1].is_some());
    }

    #[test]
    fn a_label_without_room_is_left_out() {
        let size = label_size("100 %");
        // A line out of the view.
        let at = place_labels(&[square(500.0, 500.0, 50.0)], &[size], (400.0, 400.0));
        assert_eq!(at[0], None);
        // Two lines on each other in a narrow view: room for one label only.
        let line = vec![(vec![(0.0, 10.0), (60.0, 10.0)], false)];
        let at = place_labels(&[line.clone(), line], &[size, size], (60.0, 20.0));
        assert_eq!(at[0], Some((32.0, 10.0)));
        assert_eq!(at[1], None);
    }

    #[test]
    fn paths_close_only_closed_rings() {
        let paths = [
            IsoPath {
                points: vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
                closed: true,
            },
            IsoPath {
                points: vec![(2.0, 2.0), (3.0, 2.5)],
                closed: false,
            },
        ];
        assert_eq!(
            iso_path(&paths),
            "M0.00 0.00L1.00 0.00L1.00 1.00ZM2.00 2.00L3.00 2.50"
        );
    }
}
