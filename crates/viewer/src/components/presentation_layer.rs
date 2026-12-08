//! SVG layer drawing the graphic objects and texts of the applied
//! presentation state over the canvas. Points are in the continuous image
//! frame, so the camera (rotation, flip, zoom) places them like the image.

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::pr::{
    GraphicKind, GraphicLayer, GraphicObject, ImagePresentation, Justification, TextObject,
    circle_points, ellipse_points, interpolated_points,
};

use crate::components::annotation_layer::LayerView;

/// Default stroke width, in CSS pixels.
const LINE_WIDTH: f64 = 1.5;
/// Default opacity of a fill.
const FILL_OPACITY: f64 = 0.3;
/// Points per segment of an interpolated curve.
const CURVE_DETAIL: usize = 16;
/// Text size, in CSS pixels.
const TEXT_SIZE: f64 = 13.0;

/// Whether a text can be placed: it needs a box or an anchor.
fn placeable(t: &TextObject) -> bool {
    t.bounding_box.is_some() || t.anchor.is_some()
}

/// Number of objects and texts of the image on layers that are not hidden
/// and that get drawn.
pub fn drawn_count(pr: &ImagePresentation, hidden: &[String]) -> usize {
    let shown = |l: &GraphicLayer| !hidden.contains(&l.name);
    pr.graphics.iter().filter(|(l, _)| shown(l)).count()
        + pr.texts
            .iter()
            .filter(|(l, t)| shown(l) && placeable(t))
            .count()
}

fn rgb([r, g, b]: [u8; 3]) -> String {
    format!("rgb({r}, {g}, {b})")
}

fn points_attr(points: &[(f64, f64)]) -> String {
    points
        .iter()
        .map(|p| format!("{:.1},{:.1}", p.0, p.1))
        .collect::<Vec<_>>()
        .join(" ")
}

fn kind_name(kind: GraphicKind) -> &'static str {
    match kind {
        GraphicKind::Point => "point",
        GraphicKind::Polyline => "polyline",
        GraphicKind::Interpolated => "interpolated",
        GraphicKind::Circle => "circle",
        GraphicKind::Ellipse => "ellipse",
    }
}

/// Outline in image coordinates and whether it is closed; `None` when the
/// object has too few points for its kind.
fn outline(g: &GraphicObject) -> Option<(Vec<(f64, f64)>, bool)> {
    let p = &g.points;
    match g.kind {
        GraphicKind::Point => None,
        GraphicKind::Polyline => (p.len() >= 2).then(|| (p.clone(), g.filled)),
        GraphicKind::Interpolated => {
            (p.len() >= 2).then(|| (interpolated_points(p, g.filled, CURVE_DETAIL), g.filled))
        }
        GraphicKind::Circle => (p.len() >= 2).then(|| (circle_points(p[0], p[1]), true)),
        GraphicKind::Ellipse => {
            (p.len() >= 4).then(|| (ellipse_points([p[0], p[1]], [p[2], p[3]]), true))
        }
    }
}

/// A graphic object in image space: everything but the camera is resolved.
#[derive(PartialEq)]
struct PreparedGraphic {
    layer: String,
    kind: GraphicKind,
    filled: bool,
    style: String,
    /// Outline and whether it is closed.
    outline: Option<(Vec<(f64, f64)>, bool)>,
    /// Position of a point object.
    point: Option<(f64, f64)>,
}

/// A text in image space.
#[derive(PartialEq)]
struct PreparedText {
    layer: String,
    text: String,
    justification: Justification,
    /// Corners of the box.
    rect: Option<((f64, f64), (f64, f64))>,
    /// Anchor point and whether its line is drawn.
    anchor: Option<((f64, f64), bool)>,
    colour: Option<[u8; 3]>,
}

#[derive(PartialEq)]
enum Prepared {
    Graphic(PreparedGraphic),
    Text(PreparedText),
}

fn prepare_graphic(layer: &GraphicLayer, g: &GraphicObject) -> PreparedGraphic {
    let line = g.line.as_ref();
    let colour = line.and_then(|l| l.colour).or(layer.colour);
    let mut style = String::new();
    if let Some(c) = colour {
        style += &format!("stroke:{};", rgb(c));
    }
    style += &format!(
        "stroke-width:{}px;",
        line.and_then(|l| l.thickness).unwrap_or(LINE_WIDTH)
    );
    if line.is_some_and(|l| l.dashed) {
        style += "stroke-dasharray:6 4;";
    }
    // A filled object takes the fill colour, else the line's.
    if g.filled {
        let c = g.fill.as_ref().and_then(|f| f.colour).or(colour);
        let opacity = g
            .fill
            .as_ref()
            .and_then(|f| f.opacity)
            .unwrap_or(FILL_OPACITY);
        style += &format!(
            "fill:{};fill-opacity:{opacity};",
            c.map_or_else(|| "var(--pr-default)".to_owned(), rgb)
        );
    }
    let outline = outline(g);
    let point = outline
        .is_none()
        .then(|| g.points.first().copied())
        .flatten();
    PreparedGraphic {
        layer: layer.name.clone(),
        kind: g.kind,
        filled: g.filled,
        style,
        outline,
        point,
    }
}

/// What the layer draws for a state, in image space, in drawing order: layer
/// by layer (by layer order, then as met), the graphics then the texts of
/// each, so that a higher layer covers a lower one. Recomputed only when the
/// state or the hidden layers change, not on every camera move.
fn prepare(pr: &ImagePresentation, hidden: &[String]) -> Vec<Prepared> {
    let mut layers: Vec<&GraphicLayer> = Vec::new();
    let all = pr.graphics.iter().map(|(l, _)| l);
    for l in all.chain(pr.texts.iter().map(|(l, _)| l)) {
        if !hidden.contains(&l.name) && !layers.iter().any(|k| k.name == l.name) {
            layers.push(l);
        }
    }
    // Stable: layers of the same order stay as met.
    layers.sort_by_key(|l| l.order);
    let mut out = Vec::new();
    for layer in layers {
        let on = |l: &GraphicLayer| l.name == layer.name;
        out.extend(
            pr.graphics
                .iter()
                .filter(|(l, _)| on(l))
                .map(|(l, g)| Prepared::Graphic(prepare_graphic(l, g))),
        );
        out.extend(
            pr.texts
                .iter()
                .filter(|(l, t)| on(l) && placeable(t))
                .map(|(l, t)| {
                    Prepared::Text(PreparedText {
                        layer: l.name.clone(),
                        text: t.text.clone(),
                        justification: t.justification,
                        rect: t.bounding_box.map(|(_, a, b)| (a, b)),
                        anchor: t.anchor.map(|(_, p, visible)| (p, visible)),
                        colour: t.colour.or(l.colour),
                    })
                }),
        );
    }
    out
}

fn graphic_view(g: &PreparedGraphic, view: &LayerView) -> AnyView {
    let shape = match (&g.outline, g.point) {
        (Some((points, closed)), _) => {
            let css: Vec<_> = points.iter().map(|&p| view.image_to_css(p)).collect();
            let list = points_attr(&css);
            if *closed {
                view! { <polygon points=list /> }.into_any()
            } else {
                view! { <polyline points=list /> }.into_any()
            }
        }
        (None, Some(p)) => {
            let p = view.image_to_css(p);
            view! {
                <line x1=p.0 - 6.0 y1=p.1 x2=p.0 + 6.0 y2=p.1 />
                <line x1=p.0 y1=p.1 - 6.0 x2=p.0 y2=p.1 + 6.0 />
            }
            .into_any()
        }
        (None, None) => ().into_any(),
    };
    view! {
        <g
            class="pr-graphic"
            data-testid="pr-graphic"
            data-kind=kind_name(g.kind)
            data-layer=g.layer.clone()
            data-filled=g.filled.to_string()
            style=g.style.clone()
        >
            {shape}
        </g>
    }
    .into_any()
}

/// Text (and its anchor line) placed from its box or its anchor.
fn text_view(t: &PreparedText, view: &LayerView) -> AnyView {
    let anchor = t.anchor.map(|(p, visible)| (view.image_to_css(p), visible));
    // The box on screen: the camera may rotate it, the text stays upright.
    let rect = t.rect.map(|(a, b)| {
        let (a, b) = (view.image_to_css(a), view.image_to_css(b));
        (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
    });
    let text_anchor = match t.justification {
        Justification::Left => "start",
        Justification::Right => "end",
        Justification::Center => "middle",
    };
    let (x, y) = match (rect, anchor) {
        (Some((l, top, r, _)), _) => {
            let x = match t.justification {
                Justification::Left => l + 2.0,
                Justification::Right => r - 2.0,
                Justification::Center => (l + r) / 2.0,
            };
            (x, top + TEXT_SIZE)
        }
        (None, Some(((x, y), _))) => (x + 8.0, y - 8.0),
        // Filtered out by `placeable`.
        (None, None) => (0.0, 0.0),
    };
    let style = t
        .colour
        .map(|c| format!("fill:{};", rgb(c)))
        .unwrap_or_default();
    let lines: Vec<AnyView> = t
        .text
        .split('\n')
        .enumerate()
        .map(|(k, line)| {
            let dy = if k == 0 { 0.0 } else { TEXT_SIZE * 1.2 };
            view! { <tspan x=x dy=dy>{line.to_owned()}</tspan> }.into_any()
        })
        .collect();
    // The anchor line goes from the anchor point to the nearest point of the box.
    let anchor_line = anchor.filter(|(_, visible)| *visible).map(|((ax, ay), _)| {
        let (tx, ty) = match rect {
            Some((l, top, r, b)) => (ax.clamp(l, r), ay.clamp(top, b)),
            None => (x, y),
        };
        view! {
            <line
                class="pr-anchor-line"
                data-testid="pr-anchor-line"
                data-layer=t.layer.clone()
                x1=ax
                y1=ay
                x2=tx
                y2=ty
                style=t.colour.map(|c| format!("stroke:{};", rgb(c))).unwrap_or_default()
            />
        }
    });
    let frame = rect.map(|(l, top, r, b)| {
        view! { <rect class="pr-text-box" x=l y=top width=r - l height=b - top /> }
    });
    view! {
        {frame}
        {anchor_line}
        <text
            class="pr-text"
            data-testid="pr-text"
            data-layer=t.layer.clone()
            x=x
            y=y
            text-anchor=text_anchor
            style=style
        >
            {lines}
        </text>
    }
    .into_any()
}

#[component]
pub fn PresentationLayer(
    presentation: Signal<Option<Arc<ImagePresentation>>>,
    view: Signal<Option<LayerView>>,
    /// Names of the graphic layers the user hid.
    hidden_layers: Signal<Vec<String>>,
) -> impl IntoView {
    // Image-space geometry: independent of the camera.
    let prepared = Memo::new(move |_| {
        let hidden = hidden_layers.get();
        presentation.with(|pr| {
            Arc::new(
                pr.as_ref()
                    .map(|pr| prepare(pr, &hidden))
                    .unwrap_or_default(),
            )
        })
    });
    view! {
        <svg class="presentation-layer" xmlns="http://www.w3.org/2000/svg">
            {move || {
                let Some(v) = view.get() else { return ().into_any() };
                prepared
                    .get()
                    .iter()
                    .map(|p| match p {
                        Prepared::Graphic(g) => graphic_view(g, &v),
                        Prepared::Text(t) => text_view(t, &v),
                    })
                    .collect_view()
                    .into_any()
            }}
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::pr::{LutShape, Units};

    fn layer(name: &str) -> GraphicLayer {
        GraphicLayer {
            name: name.into(),
            order: 0,
            description: String::new(),
            colour: None,
        }
    }

    fn text(box_: bool, anchor: bool) -> TextObject {
        TextObject {
            text: "t".into(),
            bounding_box: box_.then_some((Units::Pixel, (0.0, 0.0), (1.0, 1.0))),
            justification: Justification::Left,
            anchor: anchor.then_some((Units::Pixel, (0.0, 0.0), true)),
            colour: None,
        }
    }

    fn state(texts: Vec<(GraphicLayer, TextObject)>) -> ImagePresentation {
        let graphic = GraphicObject {
            units: Units::Pixel,
            kind: GraphicKind::Polyline,
            points: vec![(0.0, 0.0), (1.0, 1.0)],
            filled: false,
            line: None,
            fill: None,
        };
        ImagePresentation {
            graphics: vec![(layer("A"), graphic)],
            texts,
            voi: None,
            shape: LutShape::Identity,
            shutter: Default::default(),
            displayed_area: None,
            spatial: Default::default(),
            overlays: Vec::new(),
            shutter_overlay: None,
            palette: None,
        }
    }

    #[test]
    fn layers_are_drawn_in_order_graphics_and_texts_together() {
        let ordered = |name: &str, order: i32| GraphicLayer {
            order,
            ..layer(name)
        };
        let mut pr = state(vec![
            (ordered("LOW", 1), text(true, false)),
            (ordered("HIGH", 2), text(true, false)),
        ]);
        pr.graphics = vec![
            (ordered("LOW", 1), pr.graphics[0].1.clone()),
            (ordered("HIGH", 2), pr.graphics[0].1.clone()),
        ];
        let drawn: Vec<(String, &str)> = prepare(&pr, &[])
            .iter()
            .map(|p| match p {
                Prepared::Graphic(g) => (g.layer.clone(), "graphic"),
                Prepared::Text(t) => (t.layer.clone(), "text"),
            })
            .collect();
        let expected = [
            ("LOW", "graphic"),
            ("LOW", "text"),
            ("HIGH", "graphic"),
            ("HIGH", "text"),
        ];
        assert_eq!(
            drawn,
            expected.map(|(l, k)| (l.to_owned(), k)),
            "a higher layer's graphics cover a lower layer's texts"
        );
        // A hidden layer drops out whole.
        assert_eq!(prepare(&pr, &["LOW".to_owned()]).len(), 2);
    }

    #[test]
    fn drawn_count_skips_texts_that_cannot_be_placed_and_hidden_layers() {
        let pr = state(vec![
            (layer("A"), text(true, false)),
            (layer("A"), text(false, true)),
            (layer("A"), text(false, false)),
            (layer("B"), text(true, true)),
        ]);
        assert_eq!(drawn_count(&pr, &[]), 4);
        assert_eq!(drawn_count(&pr, &["B".to_owned()]), 3);
        assert_eq!(drawn_count(&pr, &["A".to_owned()]), 1);
        // The count is what gets drawn.
        assert_eq!(prepare(&pr, &[]).len(), drawn_count(&pr, &[]));
        assert_eq!(
            prepare(&pr, &["A".to_owned()]).len(),
            drawn_count(&pr, &["A".to_owned()])
        );
    }
}
