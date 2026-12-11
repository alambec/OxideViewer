//! « Capture PNG »: a viewport as it is shown — the WebGL canvas (image, PET,
//! dose wash, segmentations), then its SVG layers in their stacking order
//! (isodoses, RT structures, isocentres, presentation graphics, annotations, reference
//! lines, crosshair; in 3D, the marks of the RT structures and the
//! crosshair), then its colour scales and isodose legend, then the study
//! badge of its cell when several studies are open (BF-06). The corner
//! texts (patient, study, slice) stay out of the file, as before.
//!
//! The SVG layers are serialised with their computed styles inlined (their
//! colours and strokes come from the stylesheet) and drawn as images; the
//! scales and legends are painted from their boxes (backgrounds, the colour
//! bar from its colour table, texts). If the browser refuses to export the
//! composed image, the bare canvas is downloaded.

use js_sys::encode_uri_component;
use oxideviewer_core::colormap::Colormap;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    CanvasRenderingContext2d, CssStyleDeclaration, DomRect, Element, HtmlCanvasElement,
    HtmlImageElement, Window, XmlSerializer,
};

/// SVG layers of a viewport that go into the capture (not the contour being
/// drawn).
pub const LAYER_SELECTOR: &str = "svg.isodose-layer, svg.rt-layer, svg.plan-layer, svg.presentation-layer, \
     svg.annotation-layer, svg.reference-layer, svg.crosshair-layer, svg.vrt-marks-layer, \
     svg.vrt-crosshair-layer";

/// HTML boxes painted over the layers: colour scales and isodose legends.
pub const BOX_SELECTOR: &str = ".color-scale, .isodose-legend";

/// Boxes of the viewport's cell painted last: the study badge (BF-06,
/// several studies open), so the file says which study it shows.
pub const CELL_BOX_SELECTOR: &str = ":scope > .cell-study";

/// Computed properties copied onto each element of a serialised SVG layer.
const SVG_PROPERTIES: [&str; 20] = [
    "display",
    "visibility",
    "opacity",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-dasharray",
    "stroke-linecap",
    "stroke-linejoin",
    "vector-effect",
    "paint-order",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-anchor",
    "dominant-baseline",
];

/// File name of a capture: `oxideviewer-<series>-<slice>.png` (slice from 1),
/// `oxideviewer-<series>.png` without a slice (a whole slide).
pub fn file_name(series: &str, slice: Option<usize>) -> String {
    match slice {
        Some(slice) => format!("oxideviewer-{series}-{}.png", slice + 1),
        None => format!("oxideviewer-{series}.png"),
    }
}

/// Canvas font of a text whose computed font is `style weight size family`,
/// `scale` device pixels per CSS pixel.
pub fn font_spec(style: &str, weight: &str, size: &str, family: &str, scale: f64) -> String {
    let px = size
        .trim()
        .trim_end_matches("px")
        .parse::<f64>()
        .unwrap_or(12.0);
    let style = if style.trim().is_empty() {
        "normal"
    } else {
        style.trim()
    };
    let weight = if weight.trim().is_empty() {
        "normal"
    } else {
        weight.trim()
    };
    let family = if family.trim().is_empty() {
        "sans-serif"
    } else {
        family.trim()
    };
    format!("{style} {weight} {:.2}px {family}", px * scale)
}

/// Whether a computed colour paints nothing.
pub fn is_transparent(color: &str) -> bool {
    let c = color.replace(' ', "");
    c.is_empty() || c == "transparent" || c.starts_with("rgba(") && c.ends_with(",0)")
}

/// Horizontal anchor of a text box `[left, left + width]` for a computed
/// `text-align`: (x, canvas `textAlign`).
pub fn text_anchor(align: &str, left: f64, width: f64) -> (f64, &'static str) {
    match align.trim() {
        "center" => (left + width / 2.0, "center"),
        "right" | "end" => (left + width, "right"),
        _ => (left, "left"),
    }
}

/// Downloads the capture of viewport `index`.
pub async fn capture_viewport(index: usize) -> Result<(), JsValue> {
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let viewport = document
        .query_selector(&format!("[data-testid='viewport-{index}']"))?
        .ok_or("no viewport")?;
    let canvas: HtmlCanvasElement = viewport
        .query_selector("canvas")?
        .ok_or("no canvas")?
        .dyn_into()?;
    let series = viewport
        .get_attribute("data-series-number")
        .unwrap_or_else(|| "0".into());
    let slice = viewport
        .get_attribute("data-slice")
        .and_then(|s| s.parse::<usize>().ok());
    let url = match compose(&window, &viewport, &canvas).await {
        Ok(url) => url,
        Err(e) => {
            web_sys::console::warn_2(&"capture: canvas only".into(), &e);
            canvas.to_data_url_with_type("image/png")?
        }
    };
    save_png(&url, file_name(&series, slice)).await
}

/// Saves a PNG data URL through `download::save` (the native host's share sheet under the
/// iPad app; a `data:` link is not reliable in a WebView).
pub async fn save_png(url: &str, name: String) -> Result<(), JsValue> {
    let (_, data) = crate::download::data_url_bytes(url).ok_or("not a data URL")?;
    let file = crate::download::DownloadFile {
        name,
        mime: "image/png",
        data,
    };
    crate::download::save(vec![file])
        .await
        .map(|_| ())
        .map_err(|e| JsValue::from_str(&e))
}

/// The canvas with the layers and boxes of `viewport` drawn over it, as a
/// PNG data URL.
async fn compose(
    window: &Window,
    viewport: &Element,
    canvas: &HtmlCanvasElement,
) -> Result<String, JsValue> {
    compose_canvas(window, viewport, canvas)
        .await?
        .to_data_url_with_type("image/png")
}

/// The pixels of viewport `index` as the capture draws them (canvas, layers, scales), RGB
/// row by row, with their width and height: what a key image of a 3D view or of a slide is
/// made of. The bare canvas when the layers cannot be drawn.
pub async fn viewport_rgb(index: usize) -> Result<(Vec<u8>, u32, u32), JsValue> {
    let window = web_sys::window().ok_or("no window")?;
    let document = window.document().ok_or("no document")?;
    let viewport = document
        .query_selector(&format!("[data-testid='viewport-{index}']"))?
        .ok_or("no viewport")?;
    let canvas: HtmlCanvasElement = viewport
        .query_selector("canvas")?
        .ok_or("no canvas")?
        .dyn_into()?;
    let out = match compose_canvas(&window, &viewport, &canvas).await {
        Ok(out) => out,
        Err(e) => {
            web_sys::console::warn_2(&"capture: canvas only".into(), &e);
            let out: HtmlCanvasElement = document.create_element("canvas")?.dyn_into()?;
            out.set_width(canvas.width());
            out.set_height(canvas.height());
            let ctx: CanvasRenderingContext2d =
                out.get_context("2d")?.ok_or("no 2d context")?.dyn_into()?;
            ctx.draw_image_with_html_canvas_element(&canvas, 0.0, 0.0)?;
            out
        }
    };
    let (w, h) = (out.width(), out.height());
    if w == 0 || h == 0 {
        return Err("empty canvas".into());
    }
    let ctx: CanvasRenderingContext2d =
        out.get_context("2d")?.ok_or("no 2d context")?.dyn_into()?;
    let rgba = ctx
        .get_image_data(0.0, 0.0, f64::from(w), f64::from(h))?
        .data()
        .0;
    let rgb = rgba
        .chunks_exact(4)
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    Ok((rgb, w, h))
}

/// The canvas with the layers and boxes of `viewport` drawn over it.
async fn compose_canvas(
    window: &Window,
    viewport: &Element,
    canvas: &HtmlCanvasElement,
) -> Result<HtmlCanvasElement, JsValue> {
    let document = window.document().ok_or("no document")?;
    let frame = canvas.get_bounding_client_rect();
    if frame.width() <= 0.0 || frame.height() <= 0.0 {
        return Err("empty canvas".into());
    }
    let scale = f64::from(canvas.width()) / frame.width();
    let out: HtmlCanvasElement = document.create_element("canvas")?.dyn_into()?;
    out.set_width(canvas.width());
    out.set_height(canvas.height());
    let ctx: CanvasRenderingContext2d =
        out.get_context("2d")?.ok_or("no 2d context")?.dyn_into()?;
    ctx.draw_image_with_html_canvas_element(canvas, 0.0, 0.0)?;
    let at = |rect: &DomRect| {
        (
            (rect.left() - frame.left()) * scale,
            (rect.top() - frame.top()) * scale,
            rect.width() * scale,
            rect.height() * scale,
        )
    };
    let layers = viewport.query_selector_all(LAYER_SELECTOR)?;
    for i in 0..layers.length() {
        let Some(layer) = layers.item(i).and_then(|n| n.dyn_into::<Element>().ok()) else {
            continue;
        };
        let rect = layer.get_bounding_client_rect();
        if rect.width() <= 0.0 || rect.height() <= 0.0 || !shown(window, &layer)? {
            continue;
        }
        let image = load_image(&svg_data_url(window, &layer, &rect)?).await?;
        let (x, y, w, h) = at(&rect);
        ctx.draw_image_with_html_image_element_and_dw_and_dh(&image, x, y, w, h)?;
    }
    let mut boxes = Vec::new();
    let found = viewport.query_selector_all(BOX_SELECTOR)?;
    for i in 0..found.length() {
        boxes.extend(found.item(i).and_then(|n| n.dyn_into::<Element>().ok()));
    }
    // The study badge of its cell (BF-06), over the image like the scales.
    if let Some(cell) = viewport.closest(".viewport-cell")? {
        let found = cell.query_selector_all(CELL_BOX_SELECTOR)?;
        for i in 0..found.length() {
            boxes.extend(found.item(i).and_then(|n| n.dyn_into::<Element>().ok()));
        }
    }
    for element in boxes {
        if shown(window, &element)? {
            paint_box(window, &ctx, &element, &at, scale)?;
        }
    }
    Ok(out)
}

pub fn style_of(window: &Window, element: &Element) -> Result<CssStyleDeclaration, JsValue> {
    window
        .get_computed_style(element)?
        .ok_or_else(|| "no computed style".into())
}

fn shown(window: &Window, element: &Element) -> Result<bool, JsValue> {
    let style = style_of(window, element)?;
    Ok(style.get_property_value("display")? != "none"
        && style.get_property_value("visibility")? != "hidden")
}

/// `layer` serialised with its computed styles, sized as shown, as a data
/// URL.
pub fn svg_data_url(window: &Window, layer: &Element, rect: &DomRect) -> Result<String, JsValue> {
    let copy: Element = layer.clone_node_with_deep(true)?.dyn_into()?;
    inline_styles(window, layer, &copy)?;
    let (originals, copies) = (
        layer.query_selector_all("*")?,
        copy.query_selector_all("*")?,
    );
    for i in 0..originals.length().min(copies.length()) {
        if let (Some(a), Some(b)) = (
            originals.item(i).and_then(|n| n.dyn_into::<Element>().ok()),
            copies.item(i).and_then(|n| n.dyn_into::<Element>().ok()),
        ) {
            inline_styles(window, &a, &b)?;
        }
    }
    copy.set_attribute("xmlns", "http://www.w3.org/2000/svg")?;
    copy.set_attribute("width", &rect.width().to_string())?;
    copy.set_attribute("height", &rect.height().to_string())?;
    // Placed by the caller: no CSS position or size of its own.
    copy.remove_attribute("class")?;
    let xml = XmlSerializer::new()?.serialize_to_string(&copy)?;
    Ok(format!(
        "data:image/svg+xml;charset=utf-8,{}",
        String::from(encode_uri_component(&xml))
    ))
}

fn inline_styles(window: &Window, from: &Element, to: &Element) -> Result<(), JsValue> {
    let style = style_of(window, from)?;
    let mut inline = String::new();
    for property in SVG_PROPERTIES {
        let value = style.get_property_value(property)?;
        if !value.is_empty() {
            inline.push_str(&format!("{property}:{value};"));
        }
    }
    to.set_attribute("style", &inline)
}

pub async fn load_image(src: &str) -> Result<HtmlImageElement, JsValue> {
    let image = HtmlImageElement::new()?;
    image.set_src(src);
    JsFuture::from(image.decode()).await?;
    Ok(image)
}

/// Paints `element` and its descendants: background colours, the colour
/// bar of a scale (from its colour table), texts.
fn paint_box(
    window: &Window,
    ctx: &CanvasRenderingContext2d,
    element: &Element,
    at: &dyn Fn(&DomRect) -> (f64, f64, f64, f64),
    scale: f64,
) -> Result<(), JsValue> {
    let colormap = element
        .closest("[data-colormap]")?
        .and_then(|e| e.get_attribute("data-colormap"))
        .and_then(|key| Colormap::from_key(&key));
    let mut elements = vec![element.clone()];
    let all = element.query_selector_all("*")?;
    for i in 0..all.length() {
        if let Some(e) = all.item(i).and_then(|n| n.dyn_into::<Element>().ok()) {
            elements.push(e);
        }
    }
    for e in elements {
        let rect = e.get_bounding_client_rect();
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            continue;
        }
        let style = style_of(window, &e)?;
        if style.get_property_value("visibility")? == "hidden" {
            continue;
        }
        let (x, y, w, h) = at(&rect);
        let background = style.get_property_value("background-color")?;
        if !is_transparent(&background) {
            ctx.set_fill_style_str(&background);
            ctx.fill_rect(x, y, w, h);
        }
        if e.class_list().contains("color-scale-bar")
            && let Some(map) = colormap
        {
            // `linear-gradient(to top, …)`: the low end at the bottom.
            let gradient = ctx.create_linear_gradient(x, y + h, x, y);
            for k in 0..=16 {
                let t = f64::from(k) / 16.0;
                let [r, g, b] = map.rgb(t);
                gradient.add_color_stop(t as f32, &format!("rgb({r}, {g}, {b})"))?;
            }
            ctx.set_fill_style_canvas_gradient(&gradient);
            ctx.fill_rect(x, y, w, h);
        }
        let text = e.text_content().unwrap_or_default();
        if e.child_element_count() == 0 && !text.trim().is_empty() {
            ctx.set_font(&font_spec(
                &style.get_property_value("font-style")?,
                &style.get_property_value("font-weight")?,
                &style.get_property_value("font-size")?,
                &style.get_property_value("font-family")?,
                scale,
            ));
            let (tx, align) = text_anchor(&style.get_property_value("text-align")?, x, w);
            ctx.set_text_align(align);
            ctx.set_text_baseline("middle");
            ctx.set_fill_style_str(&style.get_property_value("color")?);
            ctx.set_shadow_color("rgba(0, 0, 0, 0.8)");
            ctx.set_shadow_blur(2.0 * scale);
            ctx.fill_text(text.trim(), tx, y + h / 2.0)?;
            ctx.set_shadow_color("transparent");
            ctx.set_shadow_blur(0.0);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        assert_eq!(file_name("1", Some(32)), "oxideviewer-1-33.png");
        assert_eq!(file_name("4", None), "oxideviewer-4.png");
    }

    #[test]
    fn fonts_scale_with_the_device_pixels() {
        assert_eq!(
            font_spec("normal", "500", "11px", "Inter, sans-serif", 2.0),
            "normal 500 22.00px Inter, sans-serif"
        );
        assert_eq!(
            font_spec("", "", "", "", 1.0),
            "normal normal 12.00px sans-serif"
        );
    }

    #[test]
    fn transparent_colours() {
        assert!(is_transparent("rgba(0, 0, 0, 0)"));
        assert!(is_transparent("transparent"));
        assert!(!is_transparent("rgba(10, 20, 30, 0.5)"));
        assert!(!is_transparent("rgb(0, 0, 0)"));
    }

    #[test]
    fn text_anchors() {
        assert_eq!(text_anchor("center", 10.0, 20.0), (20.0, "center"));
        assert_eq!(text_anchor("right", 10.0, 20.0), (30.0, "right"));
        assert_eq!(text_anchor("start", 10.0, 20.0), (10.0, "left"));
    }
}
