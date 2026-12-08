//! The CPU oracle of the images a 2D cell draws (BF-04 task 9, first acceptance criterion):
//! with `?debug=1`, `window.oxideviewerMprOracle(cell, x, y)` gives the modality value and the
//! RGBA the cell should show at CSS point `(x, y)` of its canvas (as `pixel` of the e2e reads
//! it: the device pixel `round(x · width / clientWidth)`), computed again through the core
//! from what the cell shows, never from the GPU:
//!
//! - an MPR plane: rows of `Volume::reslice_grid_rows`, or `Volume::slab_plane_rows` under a
//!   slab, on the store's volume and current grid (`SeriesStore::mpr`), at the cell's image;
//! - an acquired stack: its decoded frame, or under a slab the frames of
//!   `mpr::stack_slab_frames` combined by `mpr::combine_frames`, texel by texel;
//! - the texels the hardware filter blends at the centre of that device pixel, through the
//!   cell's camera (`Camera2D::screen_to_image`): bilinear on texel centres, clamped to the
//!   edge, as `LINEAR` with `CLAMP_TO_EDGE` (`NEAREST` without `OES_texture_float_linear`,
//!   as `GlRenderer` falls back);
//! - `render_rgba` of that value with the cell's window and inversion.
//!
//! It answers `{value, rgba: [r, g, b, a], image: [u, v], slab}` (`slab`: whether a slab was
//! projected), or `null` off the image, for a colour frame, before the cell has a camera and a
//! window, or while a frame of its slab is missing. Grey images only, without segmentations,
//! fusions or a presentation state's palette over them: the e2e reads pixels where none is
//! drawn.

use oxideviewer_core::image::{
    ColorAdjust, ImageFrame, ModalityLut, PixelData, VoiWindow, render_rgba,
};
use oxideviewer_core::study::Photometric;

/// The texels the texture filter blends at image point `(u, v)` of an image of `size`
/// (pixel `i` covering `[i, i + 1)`), with their weights: four, bilinear on the texel centres,
/// clamped to the edge, when `linear`, else the texel under the point. `None` off the image.
pub fn taps(u: f64, v: f64, size: (u32, u32), linear: bool) -> Option<Vec<((u32, u32), f64)>> {
    let (w, h) = size;
    if !(u.is_finite() && v.is_finite()) || w == 0 || h == 0 {
        return None;
    }
    if u < 0.0 || v < 0.0 || u >= f64::from(w) || v >= f64::from(h) {
        return None;
    }
    if !linear {
        return Some(vec![((u.floor() as u32, v.floor() as u32), 1.0)]);
    }
    let (tx, ty) = (u - 0.5, v - 0.5);
    let (fx, fy) = (tx.floor(), ty.floor());
    let (ax, ay) = (tx - fx, ty - fy);
    let clamp = |i: f64, n: u32| i.clamp(0.0, f64::from(n - 1)) as u32;
    let (x0, x1) = (clamp(fx, w), clamp(fx + 1.0, w));
    let (y0, y1) = (clamp(fy, h), clamp(fy + 1.0, h));
    Some(vec![
        ((x0, y0), (1.0 - ax) * (1.0 - ay)),
        ((x1, y0), ax * (1.0 - ay)),
        ((x0, y1), (1.0 - ax) * ay),
        ((x1, y1), ax * ay),
    ])
}

/// The rows the taps read, as `start..end`.
pub fn rows_of(taps: &[((u32, u32), f64)]) -> std::ops::Range<u32> {
    let lo = taps.iter().map(|((_, y), _)| *y).min().unwrap_or(0);
    let hi = taps.iter().map(|((_, y), _)| *y).max().unwrap_or(0);
    lo..hi + 1
}

/// The value the filter gives from `value(x, y)` at the texels of `taps`.
pub fn blend(taps: &[((u32, u32), f64)], value: impl Fn(u32, u32) -> f32) -> f32 {
    taps.iter()
        .map(|&((x, y), weight)| weight * f64::from(value(x, y)))
        .sum::<f64>() as f32
}

/// The RGBA `render_rgba` gives a grey pixel of modality value `value` under `voi`
/// (`inverted`: the inversion the cell shows, MONOCHROME1 included).
pub fn expected_rgba(value: f32, voi: &VoiWindow, inverted: bool) -> [u8; 4] {
    // The value carried exactly by the modality LUT's intercept.
    let frame = ImageFrame {
        width: 1,
        height: 1,
        data: PixelData::I32(vec![0]),
    };
    let lut = ModalityLut {
        slope: 1.0,
        intercept: f64::from(value),
    };
    let rgba = render_rgba(
        &frame,
        &lut,
        voi,
        &Photometric::Monochrome2,
        inverted,
        None,
        &ColorAdjust::IDENTITY,
    );
    [rgba[0], rgba[1], rgba[2], rgba[3]]
}

#[cfg(target_arch = "wasm32")]
mod hook {
    use std::sync::Arc;

    use leptos::prelude::*;
    use oxideviewer_core::mpr::{SlabMode, combine_frames};
    use oxideviewer_core::pr::display_inverted;
    use oxideviewer_core::study::Photometric;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;
    use wasm_bindgen::prelude::Closure;

    use super::{blend, expected_rgba, rows_of, taps};
    use crate::components::layout::MAX_CELLS;
    use crate::components::viewport::ViewState;
    use crate::data::{DecodedFrame, SeriesStore};
    use crate::mpr_orientations::Stores;

    thread_local! {
        static FLOAT_LINEAR: std::cell::OnceCell<bool> = const { std::cell::OnceCell::new() };
    }

    /// Whether this browser filters float textures linearly (`OES_texture_float_linear`), as
    /// `GlRenderer::new` asks it.
    fn float_linear() -> bool {
        FLOAT_LINEAR.with(|f| {
            *f.get_or_init(|| {
                let Some(canvas) = document()
                    .create_element("canvas")
                    .ok()
                    .and_then(|c| c.dyn_into::<web_sys::HtmlCanvasElement>().ok())
                else {
                    return false;
                };
                canvas
                    .get_context("webgl2")
                    .ok()
                    .flatten()
                    .and_then(|c| c.dyn_into::<web_sys::WebGl2RenderingContext>().ok())
                    .and_then(|gl| gl.get_extension("OES_texture_float_linear").ok().flatten())
                    .is_some()
            })
        })
    }

    /// Values of the texels a slab of an acquired stack combines at `(x, y)`.
    fn combined(frames: &[Arc<DecodedFrame>], mode: SlabMode, x: u32, y: u32) -> f32 {
        let samples: Vec<[f32; 1]> = frames
            .iter()
            .map(|f| [f.values[(y * f.width + x) as usize]])
            .collect();
        let refs: Vec<&[f32]> = samples.iter().map(|s| s.as_slice()).collect();
        let mut out = [0.0f32];
        combine_frames(&refs, mode, &mut out);
        out[0]
    }

    /// The oracle of cell `cell` at CSS point `(x, y)` of its canvas (see the module).
    fn oracle(
        states: &[RwSignal<ViewState>; MAX_CELLS],
        assignments: RwSignal<Vec<Option<String>>>,
        stores: &Stores,
        cell: usize,
        x: f64,
        y: f64,
    ) -> Option<serde_json::Value> {
        let uid = assignments
            .try_with_untracked(|a| a.get(cell).cloned().flatten())
            .flatten()?;
        let store: SeriesStore = stores.borrow().get(&uid).cloned()?;
        let state = states.get(cell)?.try_get_untracked()?;
        let stack = store.stack_untracked()?.ok()?;
        let (slice, camera, voi) = (state.slice?, state.camera?, state.voi?);
        let canvas = document()
            .query_selector(&format!("[data-testid=\"viewport-{cell}\"] canvas"))
            .ok()
            .flatten()?
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .ok()?;
        let (width, height) = (f64::from(canvas.width()), f64::from(canvas.height()));
        let (client_w, client_h) = (
            f64::from(canvas.client_width().max(1)),
            f64::from(canvas.client_height().max(1)),
        );
        let sx = (x * width / client_w).round();
        let sy = (y * height / client_h).round();
        let (u, v) = camera.screen_to_image((sx + 0.5, sy + 0.5), (width, height));
        let slab = state
            .slab
            .filter(|&s| store.slab_frames(slice, s).len() >= 2);
        let linear = float_linear();
        let value = if let Some((_, volume, grid)) = store.mpr() {
            let size = grid.size(&volume);
            let taps = taps(u, v, size, linear)?;
            let rows = rows_of(&taps);
            let mut out = vec![0.0f32; size.0 as usize * (rows.end - rows.start) as usize];
            let done = match slab {
                Some(s) => volume.slab_plane_rows(&grid, slice, s, rows.clone(), &mut out),
                None => volume.reslice_grid_rows(&grid, slice, rows.clone(), &mut out),
            };
            if !done {
                return None;
            }
            blend(&taps, |x, y| out[((y - rows.start) * size.0 + x) as usize])
        } else {
            let central = store.frame(slice)?;
            if central.is_color() {
                return None;
            }
            let size = (central.width, central.height);
            let taps = taps(u, v, size, linear)?;
            match slab {
                Some(s) => {
                    let frames: Option<Vec<Arc<DecodedFrame>>> = store
                        .slab_frames(slice, s)
                        .into_iter()
                        .map(|i| store.frame(i))
                        .collect();
                    let frames = frames?;
                    blend(&taps, |x, y| combined(&frames, s.mode, x, y))
                }
                None => blend(&taps, |x, y| {
                    central.values[(y * central.width + x) as usize]
                }),
            }
        };
        let monochrome1 = stack
            .meta(slice)
            .pixel
            .as_ref()
            .is_some_and(|p| p.photometric == Photometric::Monochrome1);
        let rgba = expected_rgba(
            value,
            &voi,
            display_inverted(None, monochrome1, state.invert),
        );
        Some(serde_json::json!({
            "value": value,
            "rgba": rgba,
            "image": [u, v],
            "slab": slab.is_some(),
        }))
    }

    /// Installs `window.oxideviewerMprOracle` (once per workspace, replacing the previous one).
    pub fn install(
        states: [RwSignal<ViewState>; MAX_CELLS],
        assignments: RwSignal<Vec<Option<String>>>,
        stores: Stores,
    ) {
        let hook =
            Closure::<dyn Fn(f64, f64, f64) -> JsValue>::new(move |cell: f64, x: f64, y: f64| {
                if !(cell >= 0.0 && (cell as usize) < MAX_CELLS) {
                    return JsValue::NULL;
                }
                oracle(&states, assignments, &stores, cell as usize, x, y)
                    .and_then(|json| js_sys::JSON::parse(&json.to_string()).ok())
                    .unwrap_or(JsValue::NULL)
            });
        let _ = js_sys::Reflect::set(&window(), &"oxideviewerMprOracle".into(), hook.as_ref());
        hook.forget();
    }
}

#[cfg(target_arch = "wasm32")]
pub use hook::install;

/// Without a browser, nothing to install.
#[cfg(not(target_arch = "wasm32"))]
pub fn install(
    _states: [leptos::prelude::RwSignal<crate::components::viewport::ViewState>;
        crate::components::layout::MAX_CELLS],
    _assignments: leptos::prelude::RwSignal<Vec<Option<String>>>,
    _stores: crate::mpr_orientations::Stores,
) {
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::image::VoiFunction;

    #[test]
    fn taps_blend_texel_centres_clamped_to_the_edge() {
        // At a texel centre, that texel alone.
        let t = taps(2.5, 1.5, (4, 3), true).unwrap();
        let v = |x: u32, y: u32| (10 * y + x) as f32;
        assert_eq!(blend(&t, v), 12.0);
        // Halfway between two centres.
        assert_eq!(blend(&taps(3.0, 1.5, (4, 3), true).unwrap(), v), 12.5);
        // Before the first centre, clamped: the edge texel.
        assert_eq!(blend(&taps(0.2, 0.1, (4, 3), true).unwrap(), v), 0.0);
        assert_eq!(rows_of(&taps(0.2, 0.1, (4, 3), true).unwrap()), 0..1);
        assert_eq!(rows_of(&taps(1.0, 1.9, (4, 3), true).unwrap()), 1..3);
        // Nearest: the texel under the point.
        assert_eq!(blend(&taps(3.9, 0.1, (4, 3), false).unwrap(), v), 3.0);
        // Off the image.
        assert!(taps(-0.1, 1.0, (4, 3), true).is_none());
        assert!(taps(1.0, 3.0, (4, 3), true).is_none());
        assert!(taps(f64::NAN, 1.0, (4, 3), true).is_none());
    }

    #[test]
    fn expected_rgba_is_render_rgba_of_the_value() {
        let voi = VoiWindow {
            center: 40.0,
            width: 400.0,
            function: VoiFunction::Linear,
        };
        let grey = |v: f32| expected_rgba(v, &voi, false);
        assert_eq!(grey(-1000.0), [0, 0, 0, 255]);
        assert_eq!(grey(1000.0), [255, 255, 255, 255]);
        assert_eq!(grey(300.0), [255, 255, 255, 255]);
        // (100 − 39.5) / 399 + 0.5 = 0.6516…: 166, 89 inverted.
        assert_eq!(grey(100.0), [166, 166, 166, 255]);
        assert_eq!(expected_rgba(100.0, &voi, true), [89, 89, 89, 255]);
    }
}
