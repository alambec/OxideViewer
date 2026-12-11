//! Viewport of a whole slide (SM): draws the tiles of the pyramid level
//! matching the zoom over the coarser levels already loaded, so the image
//! is blurred for a moment but never black or holed. The wheel zooms around
//! the pointer, dragging pans.
//!
//! The camera works in pixels of the base level (square pixels): its scale
//! is in device pixels per base pixel, like `Viewport`'s.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dicom_dictionary_std::tags;
use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::camera::Camera2D;
use oxideviewer_core::image::VoiWindow;
use oxideviewer_core::overlay::{format_da, format_person_name};
use oxideviewer_core::wsi::{
    Pyramid, level_for_scale, magnification, scale_bar, slide_limits, slide_texture_budget,
    visible_tiles, wheel_zoom_factor,
};
use send_wrapper::SendWrapper;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{PointerEvent, ResizeObserver, WheelEvent};

use crate::annotations::AnnotationStore;
use crate::components::slide_overlay::{ContourDraft, SlideLayerView, SlideOverlay};
use crate::components::viewport::{
    TOUCH_HANDLE_TOLERANCE_PX, Tool, ViewState, device_pixel_ratio, now_ms, pointer_offset,
};
use crate::data::{DecodedFrame, SeriesStore, SlideData};
use crate::i18n::{tr, trf};
use crate::render::{DrawTile, FrameKey, GlRenderer};
use crate::segmentation::SegToolSettings;
use crate::touch::{Gesture, TouchConfig, TouchTracker};
use crate::zones::ZoneOp;
use oxideviewer_core::annotation::{Annotation, AnnotationKind};
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::zone::{capsule, contour as zone_contour};

/// Tiles of margin requested around the view, for panning.
const TILE_MARGIN: u32 = 1;
/// Target length of the scale bar, in CSS pixels.
const SCALE_BAR_PX: f64 = 100.0;
/// Beyond this, the coarsest level is not wanted whole but only where seen.
const MAX_BACKGROUND_TILES: usize = 64;

/// What a mouse drag does.
#[derive(Debug, Clone)]
enum Action {
    Pan,
    Zoom,
    /// Brush or eraser stroke on zone `uid`, last point in base pixels.
    Brush {
        uid: String,
        last: (f64, f64),
        erase: bool,
    },
    Contour,
    /// A measurement being drawn from `start` (CSS pixels).
    Measure {
        start: (f64, f64),
    },
    /// Point `index` of measurement `id` moved.
    Handle {
        id: u32,
        index: usize,
    },
}

/// A mouse drag in progress.
#[derive(Debug, Clone)]
struct Drag {
    action: Action,
    /// Last pointer position, client CSS pixels.
    last: (f64, f64),
    /// Where the drag started, device pixels of the canvas (zoom anchor).
    anchor: (f64, f64),
}

/// Distance (CSS pixels) within which a press grabs a measurement handle.
const HANDLE_TOLERANCE_PX: f64 = 6.0;
/// Zoom of a double tap on a slide.
const TOUCH_DOUBLE_TAP_ZOOM: f64 = 2.0;
/// Shorter drags do not create a measurement.
const MIN_DRAG_PX: f64 = 3.0;
/// Minimum pointer travel (CSS pixels) between two points of a contour.
const CONTOUR_STEP_PX: f64 = 2.0;

/// A decoded tile to draw and where (base pixels).
struct CachedTile {
    id: usize,
    origin: (f64, f64),
    size: (f64, f64),
    frame: Arc<DecodedFrame>,
}

/// Tiles the view wants, in download order: the coarsest level (the
/// background always there), then the visible tiles of every level from
/// coarse to `level`, each from the centre of the view outwards.
fn wanted_tiles(p: &Pyramid, level: usize, camera: &Camera2D, view: (f64, f64)) -> Vec<usize> {
    let coarsest = p.coarsest();
    let mut wanted = p.level_tiles(coarsest);
    if wanted.len() > MAX_BACKGROUND_TILES {
        wanted = visible_tiles(p, coarsest, camera, view, TILE_MARGIN);
    }
    // Then coarse to fine: each level a quarter of the next one's tiles, so
    // the view sharpens step by step, the centre of the view first.
    for l in (level + 1..coarsest).rev() {
        wanted.extend(visible_tiles(p, l, camera, view, 0));
    }
    if level < coarsest {
        wanted.extend(visible_tiles(p, level, camera, view, TILE_MARGIN));
    }
    wanted
}

#[component]
pub fn SlideViewport(
    store: SeriesStore,
    index: usize,
    tool: Signal<Tool>,
    state: RwSignal<ViewState>,
    #[prop(optional)] debug: bool,
    /// Zone tools active (a workflow for slides is followed, writable album).
    #[prop(optional, into)]
    editing: Option<Signal<bool>>,
    /// Brush radius (`radius_px`).
    #[prop(optional)]
    seg_tools: Option<SegToolSettings>,
    /// Measurements of the study (those of this slide are drawn here).
    #[prop(optional)]
    annotations: Option<AnnotationStore>,
    /// Text of a measurement.
    #[prop(optional)]
    label_of: Option<Callback<Annotation, String>>,
) -> impl IntoView {
    // Nothing of a stack applies to a slide (slices, a camera fitted to one
    // tile): start afresh unless the state is already a slide's.
    if state.with_untracked(|s| s.len != 0 || s.slice.is_some() || s.voi.is_some()) {
        state.set(ViewState::default());
    }
    let canvas_ref = NodeRef::<html::Canvas>::new();
    let size = RwSignal::new((0u32, 0u32));
    let rendered = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    // The texts at the edges grow with the viewport (`--overlay-font`), set on the canvas'
    // parent, the viewport.
    Effect::new(move |_| {
        use wasm_bindgen::JsCast;
        let size = size.get();
        if let Some(node) = canvas_ref
            .get()
            .and_then(|c| c.parent_element())
            .and_then(|p| p.dyn_into::<web_sys::HtmlElement>().ok())
        {
            crate::components::layout::set_overlay_font(
                &node,
                size,
                crate::components::viewport::device_pixel_ratio(),
            );
        }
    });
    // Level shown (0 = finest), tiles of it in view and loaded.
    let level = RwSignal::new(None::<usize>);
    let tiles_visible = RwSignal::new(0usize);
    let tiles_loaded = RwSignal::new(0usize);
    let draw_ms = RwSignal::new(0.0f64);
    let renderer: SendWrapper<Rc<RefCell<Option<GlRenderer>>>> =
        SendWrapper::new(Rc::new(RefCell::new(None)));
    let texture_budget = StoredValue::new(0usize);
    // The browser took the WebGL context back (`render::context`): nothing is drawn until it
    // gives it back, then a new renderer uploads the tiles again.
    let gl_lost = RwSignal::new(false);

    let slide = {
        let store = store.clone();
        Signal::derive(move || store.slide())
    };
    let pyramid = move || slide.get().and_then(Result::ok);
    let slide_untracked = move || slide.get_untracked().and_then(Result::ok);
    let view_of = move || {
        let (w, h) = size.get_untracked();
        (f64::from(w), f64::from(h))
    };

    // Keep the drawing buffer at the canvas' size in device pixels.
    let observer = StoredValue::new(None::<SendWrapper<(ResizeObserver, Closure<dyn FnMut()>)>>);
    Effect::new(move |_| {
        let Some(canvas) = canvas_ref.get() else {
            return;
        };
        if observer.with_value(Option::is_some) {
            return;
        }
        let target = canvas.clone();
        let callback = Closure::<dyn FnMut()>::new(move || {
            let dpr = device_pixel_ratio();
            let w = (f64::from(target.client_width()) * dpr).round() as u32;
            let h = (f64::from(target.client_height()) * dpr).round() as u32;
            if (w, h) != size.get_untracked() {
                target.set_width(w);
                target.set_height(h);
                size.set((w, h));
            }
        });
        if let Ok(resize) = ResizeObserver::new(callback.as_ref().unchecked_ref()) {
            resize.observe(&canvas);
            observer.set_value(Some(SendWrapper::new((resize, callback))));
        }
    });
    on_cleanup(move || {
        observer.try_with_value(|o| {
            if let Some(o) = o {
                o.0.disconnect();
            }
        });
    });

    // The whole slide fitted again when the view is resized or turned,
    // unless the user zoomed or panned (the draw fits it when there is no
    // camera yet). Only those are tracked: this effect writes `camera`.
    let orientation =
        Memo::new(move |_| state.with(|s| s.camera.map(|c| (c.quarter_turns, c.flip_h, c.flip_v))));
    Effect::new(move |_| {
        let (w, h) = size.get();
        orientation.track();
        let Some(slide) = pyramid() else { return };
        if w == 0 || state.with_untracked(|s| s.user_camera) {
            return;
        }
        let Some(current) = state.with_untracked(|s| s.camera) else {
            return;
        };
        let base = slide.pyramid.base_size();
        let view = (f64::from(w), f64::from(h));
        let fitted = current.refit_limited(base, view, slide_limits(base, view));
        if current != fitted {
            state.update(|s| s.camera = Some(fitted));
        }
    });

    // Draws the current state; runs in a requestAnimationFrame callback, so
    // it reads everything untracked.
    // Tiles interpolated between pixels, else drawn as squares (« Pixels nets »).
    let smooth = {
        let prefs = use_context::<crate::preferences::UserPreferences>();
        Memo::new(move |_| prefs.is_none_or(|p| p.resolved.with(|r| r.smooth)))
    };
    let draw_now: SendWrapper<Rc<dyn Fn()>> = {
        let store = store.clone();
        let renderer = renderer.clone();
        SendWrapper::new(Rc::new(move || {
            if gl_lost.try_get_untracked().unwrap_or(true) {
                return;
            }
            let (w, h) = size.get_untracked();
            let (Some(slide), Some(canvas)) = (slide_untracked(), canvas_ref.get_untracked())
            else {
                return;
            };
            let Some(st) = state.try_get_untracked() else {
                return;
            };
            if w == 0 {
                return;
            }
            let view = (f64::from(w), f64::from(h));
            // No camera yet (opening, `R`): the whole slide, fitted.
            let Some(camera) = st.camera else {
                let base = slide.pyramid.base_size();
                let fitted = Camera2D::fit_limited(base, view, 1.0, slide_limits(base, view));
                state.update(|s| {
                    s.camera = Some(fitted);
                    s.user_camera = false;
                });
                return;
            };
            let start = crate::components::viewport::now_ms();
            let p = &slide.pyramid;
            let target = level_for_scale(p, camera.scale, level.get_untracked());
            if level.get_untracked() != Some(target) {
                level.set(Some(target));
            }
            store.set_wanted_tiles(index, wanted_tiles(p, target, &camera, view));
            let shown = visible_tiles(p, target, &camera, view, 0);
            let loaded = store.tiles_loaded(&shown);
            if tiles_visible.get_untracked() != shown.len() {
                tiles_visible.set(shown.len());
            }
            if tiles_loaded.get_untracked() != loaded {
                tiles_loaded.set(loaded);
            }
            // Coarsest level first, finer ones over it, up to the target.
            let mut frames: Vec<CachedTile> = Vec::new();
            for l in (target..=p.coarsest()).rev() {
                let ids = if l == target {
                    shown.clone()
                } else {
                    visible_tiles(p, l, &camera, view, 0)
                };
                for id in ids {
                    let (Some(frame), Some((_, col, row))) = (store.tile(id), p.locate(id)) else {
                        continue;
                    };
                    let (origin, size) = p.levels[l].base_rect(col, row);
                    frames.push(CachedTile {
                        id,
                        origin,
                        size,
                        frame,
                    });
                }
            }
            let uid = store.series_uid();
            let tiles: Vec<DrawTile> = frames
                .iter()
                .map(|t| DrawTile {
                    key: FrameKey::thin(uid, t.id),
                    frame: &t.frame,
                    origin: t.origin,
                    size: t.size,
                })
                .collect();
            // Grey tiles (one channel of fluorescence) are windowed from a
            // coarse tile's range; colour tiles ignore it.
            let voi = frames
                .first()
                .map(|t| &t.frame)
                .filter(|f| !f.is_color())
                .map(|f| VoiWindow::from_min_max(f64::from(f.min), f64::from(f.max)))
                .unwrap_or_else(|| VoiWindow::from_min_max(0.0, 255.0));
            let mut slot = renderer.borrow_mut();
            if slot.is_none() {
                match GlRenderer::new(&canvas) {
                    Ok(r) => *slot = Some(r),
                    // Born lost: drawn again once the browser restores it.
                    Err(e) if e == crate::render::CONTEXT_LOST => {
                        gl_lost.set(true);
                        return;
                    }
                    Err(e) => {
                        error.set(Some(e));
                        return;
                    }
                }
            }
            let gl = slot.as_mut().expect("renderer initialised");
            let tile = (p.levels[0].tile_width, p.levels[0].tile_height);
            let budget = slide_texture_budget(view, tile);
            if texture_budget.get_value() != budget {
                texture_budget.set_value(budget);
                gl.set_texture_budget(budget);
            }
            gl.resize(w, h);
            gl.set_smooth(smooth.try_get_untracked().unwrap_or(true));
            match gl.draw_tiles(&tiles, &camera, view, &voi, st.invert, p.background) {
                Ok(()) => {
                    let drawn = !tiles.is_empty();
                    if rendered.get_untracked() != drawn {
                        rendered.set(drawn);
                    }
                    if error.with_untracked(Option::is_some) {
                        error.set(None);
                    }
                }
                Err(e) => error.set(Some(e)),
            }
            if debug {
                draw_ms.set(crate::components::viewport::now_ms() - start);
            }
        }))
    };

    let context_watch =
        StoredValue::new(None::<SendWrapper<crate::render::context::ContextLossWatch>>);
    {
        let renderer = renderer.clone();
        Effect::new(move |_| {
            let Some(canvas) = canvas_ref.get() else {
                return;
            };
            if context_watch.with_value(Option::is_some) {
                return;
            }
            let renderer = renderer.clone();
            let watch = crate::render::context::ContextLossWatch::new(
                &canvas,
                move || {
                    renderer.borrow_mut().take();
                    // The budget goes with the renderer: the new one gets it again.
                    texture_budget.try_set_value(0);
                    gl_lost.try_set(true);
                },
                move || {
                    gl_lost.try_set(false);
                },
            );
            context_watch.set_value(Some(SendWrapper::new(watch)));
        });
    }
    // Whether the context is lost, for the tests (on the cell, through its canvas: the element
    // is at the macro's attribute limit).
    Effect::new(move |_| {
        let lost = gl_lost.get();
        if let Some(cell) = canvas_ref.get().and_then(|c| c.parent_element()) {
            let _ = cell.set_attribute("data-gl-lost", if lost { "true" } else { "false" });
        }
    });

    // At most one draw per display frame, whenever the view or the
    // available tiles change.
    let frame_requested = StoredValue::new(false);
    {
        let store = store.clone();
        Effect::new(move |_| {
            store.version();
            size.track();
            state.track();
            slide.track();
            canvas_ref.track();
            gl_lost.track();
            smooth.track();
            if frame_requested.get_value() {
                return;
            }
            frame_requested.set_value(true);
            let draw_now = draw_now.clone();
            request_animation_frame(move || {
                if frame_requested
                    .try_update_value(|requested| *requested = false)
                    .is_some()
                {
                    draw_now();
                }
            });
        });
    }
    {
        let store = store.clone();
        on_cleanup(move || store.clear_wanted_tiles(index));
    }

    let limits = move || {
        let slide = slide_untracked()?;
        Some(slide_limits(slide.pyramid.base_size(), view_of()))
    };
    let seg_tools = seg_tools.unwrap_or_default();
    let annotations = annotations.unwrap_or_default();
    let label_of = label_of.unwrap_or_else(|| Callback::new(|a: Annotation| a.label));
    let editing = editing.unwrap_or_else(|| Signal::stored(false));
    // Base-level point under a CSS position of the canvas.
    let to_base = move |offset: (f64, f64)| -> Option<(f64, f64)> {
        let dpr = device_pixel_ratio();
        let camera = state.with_untracked(|s| s.camera)?;
        Some(camera.screen_to_image((offset.0 * dpr, offset.1 * dpr), view_of()))
    };
    // Base pixels per CSS pixel, and the simplification tolerance (half a
    // device pixel, in base pixels): the zone's precision follows the zoom.
    let base_per_css = move || {
        state
            .with_untracked(|s| s.camera.map(|c| device_pixel_ratio() / c.scale))
            .unwrap_or(1.0)
    };
    let tolerance = move || {
        state
            .with_untracked(|s| s.camera.map(|c| 0.5 / c.scale))
            .unwrap_or(0.5)
    };
    let layer_view = Signal::derive(move || {
        let (w, h) = size.get();
        let camera = state.with(|s| s.camera)?;
        (w > 0).then_some(SlideLayerView {
            camera,
            view: (f64::from(w), f64::from(h)),
            dpr: device_pixel_ratio(),
        })
    });
    let cursor = RwSignal::new(None::<(f64, f64)>);
    let contour = RwSignal::new(None::<ContourDraft>);
    let contour_base = StoredValue::new(Vec::<(f64, f64)>::new());
    let draft = RwSignal::new(None::<Annotation>);
    // An angle waits for its third point after its first segment is drawn.
    let angle_pending = StoredValue::new(false);
    let zones_for_tools = store.zones();
    let base_sop = {
        let store = store.clone();
        move || {
            store
                .slide_data()
                .and_then(|s| {
                    let p = &s.pyramid;
                    let tile = p.tile_ref(*p.level_tiles(0).first()?)?;
                    Some(s.instance(tile.instance).sop_instance_uid.clone())
                })
                .unwrap_or_default()
        }
    };
    let new_annotation = {
        let series_uid = store.series_uid().to_owned();
        // Its study (BF-06): the slide's.
        let study_uid = Some(store.study_uid().to_owned()).filter(|s| !s.is_empty());
        move |kind: AnnotationKind, points: Vec<(f64, f64)>| Annotation {
            id: 0,
            kind,
            series_uid: series_uid.clone(),
            sop_uid: base_sop(),
            frame: 1,
            slice: 0,
            points: points.iter().map(|&(x, y)| Vec3::new(x, y, 0.0)).collect(),
            label: String::new(),
            study_uid: study_uid.clone(),
            ..Default::default()
        }
    };
    let finish_annotation = move |mut a: Annotation| {
        if a.kind == AnnotationKind::Arrow {
            a.label = window()
                .prompt_with_message(tr("Texte de la flèche"))
                .ok()
                .flatten()
                .unwrap_or_default();
        }
        let id = annotations.add(a);
        annotations.selected.set(Some(id));
    };
    // Reach of a press on a handle: wider for a finger than for a mouse.
    let handle_tolerance = StoredValue::new(HANDLE_TOLERANCE_PX);
    // A handle of a measurement of this slide near a CSS position.
    let handle_at = {
        let series_uid = store.series_uid().to_owned();
        move |offset: (f64, f64)| -> Option<(u32, usize)> {
            let v = layer_view.get_untracked()?;
            annotations.list.with_untracked(|list| {
                list.iter()
                    .filter(|a| a.series_uid == series_uid)
                    .find_map(|a| {
                        a.points.iter().enumerate().find_map(|(i, p)| {
                            let c = v.to_css((p.x, p.y));
                            ((c.0 - offset.0).hypot(c.1 - offset.1) <= handle_tolerance.get_value())
                                .then_some((a.id, i))
                        })
                    })
            })
        }
    };
    let drag = StoredValue::new(None::<Drag>);
    // Press of `button` at a CSS position of the canvas (`position`: in the
    // coordinates of the later moves, client ones for a mouse).
    let begin = {
        let zones = zones_for_tools.clone();
        let new_annotation = new_annotation.clone();
        move |button: i16, offset: (f64, f64), position: (f64, f64), shift: bool| {
            let dpr = device_pixel_ratio();
            let Some(point) = to_base(offset) else { return };
            let chosen = tool.get_untracked();
            let action = match button {
                1 => Action::Pan,
                2 => Action::Zoom,
                _ => match chosen {
                    Tool::Zoom => Action::Zoom,
                    Tool::Brush | Tool::Eraser if editing.get_untracked() => {
                        let Some(zones) = &zones else { return };
                        let Some(uid) = zones.editable_zone(tr("Zone {n}")) else {
                            return;
                        };
                        let erase = chosen == Tool::Eraser;
                        let radius = seg_tools.radius_px.get_untracked() * base_per_css();
                        let disc = capsule(point, point, radius);
                        zones.begin_edit(&uid);
                        let op = if erase {
                            ZoneOp::Remove(disc)
                        } else {
                            ZoneOp::Add(disc)
                        };
                        zones.apply(&uid, &op, tolerance());
                        Action::Brush {
                            uid,
                            last: point,
                            erase,
                        }
                    }
                    Tool::Contour if editing.get_untracked() => {
                        contour.set(Some((vec![offset], shift)));
                        contour_base.set_value(vec![point]);
                        Action::Contour
                    }
                    // Cobb angles, polygons, freehand regions and polylines
                    // are not offered on a slide (its zones are its regions):
                    // the press pans.
                    t if t.annotation_kind().is_some() && !t.is_traced() => {
                        let kind = t.annotation_kind().expect("checked");
                        if let Some((id, index)) = handle_at(offset) {
                            annotations.selected.set(Some(id));
                            Action::Handle { id, index }
                        } else if kind == AnnotationKind::Probe {
                            finish_annotation(new_annotation(kind, vec![point]));
                            return;
                        } else if kind == AnnotationKind::Angle && angle_pending.get_value() {
                            angle_pending.set_value(false);
                            if let Some(mut a) = draft.get_untracked() {
                                a.points[2] = Vec3::new(point.0, point.1, 0.0);
                                draft.set(None);
                                finish_annotation(a);
                            }
                            return;
                        } else {
                            let n = if kind == AnnotationKind::Angle { 3 } else { 2 };
                            draft.set(Some(new_annotation(kind, vec![point; n])));
                            Action::Measure { start: offset }
                        }
                    }
                    _ => Action::Pan,
                },
            };
            drag.set_value(Some(Drag {
                action,
                last: position,
                anchor: (offset.0 * dpr, offset.1 * dpr),
            }));
        }
    };
    // Drag to a CSS position (`position` as for `begin`), or the pointer
    // moving over the slide.
    let drag_to = {
        let zones = zones_for_tools.clone();
        move |offset: (f64, f64), position: (f64, f64)| {
            cursor.set(Some(offset));
            let Some(mut d) = drag.get_value() else {
                // The third point of an angle follows the pointer.
                if angle_pending.get_value()
                    && let Some(point) = to_base(offset)
                {
                    draft.update(|a| {
                        if let Some(a) = a {
                            a.points[2] = Vec3::new(point.0, point.1, 0.0);
                        }
                    });
                }
                return;
            };
            let delta = (position.0 - d.last.0, position.1 - d.last.1);
            d.last = position;
            let dpr = device_pixel_ratio();
            let point = to_base(offset);
            match &mut d.action {
                Action::Pan | Action::Zoom => {
                    let (view, Some(limits)) = (view_of(), limits()) else {
                        return;
                    };
                    let zoom = matches!(d.action, Action::Zoom);
                    let anchor = d.anchor;
                    state.update(|s| {
                        let Some(c) = s.camera.as_mut() else { return };
                        if zoom {
                            // Down zooms in, as in OHIF (Cornerstone).
                            c.zoom_at_limited(anchor, (delta.1 / 200.0).exp(), view, limits);
                        } else {
                            c.pan((delta.0 * dpr, delta.1 * dpr));
                        }
                        s.user_camera = true;
                    });
                }
                Action::Brush { uid, last, erase } => {
                    if let (Some(zones), Some(point)) = (&zones, point) {
                        let radius = seg_tools.radius_px.get_untracked() * base_per_css();
                        let band = capsule(*last, point, radius);
                        let op = if *erase {
                            ZoneOp::Remove(band)
                        } else {
                            ZoneOp::Add(band)
                        };
                        zones.apply(uid, &op, tolerance());
                        *last = point;
                    }
                }
                Action::Contour => {
                    let far_enough = contour.with_untracked(|c| {
                        c.as_ref().and_then(|(c, _)| c.last()).is_none_or(|last| {
                            (offset.0 - last.0).hypot(offset.1 - last.1) >= CONTOUR_STEP_PX
                        })
                    });
                    if far_enough && let Some(point) = point {
                        contour.update(|c| {
                            if let Some((c, _)) = c {
                                c.push(offset);
                            }
                        });
                        contour_base.update_value(|c| c.push(point));
                    }
                }
                Action::Measure { .. } => {
                    if let Some(point) = point {
                        draft.update(|a| {
                            if let Some(a) = a {
                                let p = Vec3::new(point.0, point.1, 0.0);
                                // An angle's vertex follows until its first segment is drawn.
                                for q in a.points.iter_mut().skip(1) {
                                    *q = p;
                                }
                            }
                        });
                    }
                }
                Action::Handle { id, index } => {
                    if let Some(point) = point {
                        annotations.set_point(*id, *index, Vec3::new(point.0, point.1, 0.0));
                    }
                }
            }
            drag.set_value(Some(d));
        }
    };
    // Release at a CSS position.
    let finish = {
        let zones = zones_for_tools.clone();
        move |offset: (f64, f64)| {
            let Some(d) = drag.get_value() else { return };
            drag.set_value(None);
            match d.action {
                Action::Brush { .. } => {
                    if let Some(zones) = &zones {
                        zones.end_edit();
                    }
                }
                Action::Contour => {
                    let erase = contour.with_untracked(|c| c.as_ref().is_some_and(|c| c.1));
                    contour.set(None);
                    let points = contour_base.get_value();
                    if let (Some(zones), Some(polygon)) = (&zones, zone_contour(&points))
                        && let Some(uid) = zones.editable_zone(tr("Zone {n}"))
                    {
                        zones.begin_edit(&uid);
                        let op = if erase {
                            ZoneOp::Remove(polygon)
                        } else {
                            ZoneOp::Add(polygon)
                        };
                        zones.apply(&uid, &op, tolerance());
                        zones.end_edit();
                    }
                }
                Action::Measure { start } => {
                    let long_enough = (offset.0 - start.0).hypot(offset.1 - start.1) >= MIN_DRAG_PX;
                    let Some(a) = draft.get_untracked() else {
                        return;
                    };
                    if !long_enough {
                        draft.set(None);
                    } else if a.kind == AnnotationKind::Angle {
                        angle_pending.set_value(true);
                    } else {
                        draft.set(None);
                        finish_annotation(a);
                    }
                }
                Action::Pan | Action::Zoom | Action::Handle { .. } => {}
            }
        }
    };
    // Fingers (`crate::touch`): one drives the tool once it moved (pans by
    // default), a tap presses and releases it, two pinch and pan, a double
    // tap with a tool that pans zooms in there.
    let touches = StoredValue::new(TouchTracker::new(TouchConfig::default()));
    let zoom_by = move |at: (f64, f64), factor: f64| {
        let (view, Some(limits)) = (view_of(), limits()) else {
            return;
        };
        let dpr = device_pixel_ratio();
        state.update(|s| {
            if let Some(c) = s.camera.as_mut() {
                c.zoom_at_limited((at.0 * dpr, at.1 * dpr), factor, view, limits);
                s.user_camera = true;
            }
        });
    };
    let on_gestures = {
        let begin = begin.clone();
        let drag_to = drag_to.clone();
        let finish = finish.clone();
        move |gestures: Vec<Gesture>| {
            let chosen = tool.get_untracked();
            // The free third point of an angle follows the finger and is
            // placed where it leaves the slide.
            let placing_vertex = chosen == Tool::Angle && angle_pending.get_value();
            let pans = (!chosen.is_annotation() || chosen.is_traced())
                && (chosen != Tool::Zoom)
                && !(editing.get_untracked()
                    && matches!(chosen, Tool::Brush | Tool::Eraser | Tool::Contour));
            for gesture in gestures {
                match gesture {
                    Gesture::Start { at } => {
                        if !placing_vertex {
                            handle_tolerance.set_value(TOUCH_HANDLE_TOLERANCE_PX);
                            begin(0, at, at, false);
                        }
                    }
                    Gesture::Move { at } => drag_to(at, at),
                    Gesture::End { at } => {
                        if placing_vertex && drag.get_value().is_none() {
                            begin(0, at, at, false);
                        }
                        finish(at);
                        cursor.set(None);
                    }
                    Gesture::Tap { at, double } => {
                        if double && pans {
                            zoom_by(at, TOUCH_DOUBLE_TAP_ZOOM);
                        } else {
                            handle_tolerance.set_value(TOUCH_HANDLE_TOLERANCE_PX);
                            begin(0, at, at, false);
                            finish(at);
                        }
                        cursor.set(None);
                    }
                    Gesture::Transform {
                        center,
                        factor,
                        pan,
                    } => {
                        let (view, Some(limits)) = (view_of(), limits()) else {
                            continue;
                        };
                        let dpr = device_pixel_ratio();
                        state.update(|s| {
                            if let Some(c) = s.camera.as_mut() {
                                c.zoom_at_limited(
                                    (center.0 * dpr, center.1 * dpr),
                                    factor,
                                    view,
                                    limits,
                                );
                                c.pan((pan.0 * dpr, pan.1 * dpr));
                                s.user_camera = true;
                            }
                        });
                    }
                    Gesture::Scroll(_) => {}
                }
            }
        }
    };
    let on_pointer_down = {
        let on_gestures = on_gestures.clone();
        move |ev: PointerEvent| {
            ev.prevent_default();
            if let Some(canvas) = canvas_ref.get_untracked() {
                let _ = canvas.set_pointer_capture(ev.pointer_id());
            }
            let offset = pointer_offset(&ev);
            if ev.pointer_type() == "touch" {
                let mut out = Vec::new();
                touches.update_value(|t| out = t.down(ev.pointer_id(), offset, now_ms()));
                on_gestures(out);
                return;
            }
            handle_tolerance.set_value(HANDLE_TOLERANCE_PX);
            begin(
                ev.button(),
                offset,
                (f64::from(ev.client_x()), f64::from(ev.client_y())),
                ev.shift_key(),
            );
        }
    };
    let on_pointer_move = {
        let on_gestures = on_gestures.clone();
        move |ev: PointerEvent| {
            let offset = pointer_offset(&ev);
            if ev.pointer_type() == "touch" {
                let mut out = Vec::new();
                touches.update_value(|t| out = t.moved(ev.pointer_id(), offset, now_ms()));
                on_gestures(out);
                return;
            }
            drag_to(offset, (f64::from(ev.client_x()), f64::from(ev.client_y())));
        }
    };
    let on_pointer_up = move |ev: PointerEvent| {
        if ev.pointer_type() == "touch" {
            let mut out = Vec::new();
            touches.update_value(|t| {
                out = if ev.type_() == "pointercancel" {
                    t.cancel(ev.pointer_id(), now_ms())
                } else {
                    t.up(ev.pointer_id(), pointer_offset(&ev), now_ms())
                }
            });
            on_gestures(out);
            return;
        }
        finish(pointer_offset(&ev));
    };
    let on_wheel = move |ev: WheelEvent| {
        ev.prevent_default();
        if ev.delta_y() == 0.0 {
            return;
        }
        let dpr = device_pixel_ratio();
        let offset = pointer_offset(&ev);
        let factor = wheel_zoom_factor(ev.delta_y(), ev.delta_mode());
        let (view, Some(limits)) = (view_of(), limits()) else {
            return;
        };
        state.update(|s| {
            if let Some(c) = s.camera.as_mut() {
                c.zoom_at_limited((offset.0 * dpr, offset.1 * dpr), factor, view, limits);
                s.user_camera = true;
            }
        });
    };
    let brush_cursor = move || {
        let (x, y) = cursor.get()?;
        let shown = editing.get() && matches!(tool.get(), Tool::Brush | Tool::Eraser);
        shown.then(|| {
            let r = seg_tools.radius_px.get();
            view! {
                <div
                    class="brush-cursor"
                    style=format!("left: {:.1}px; top: {:.1}px; width: {:.1}px; height: {:.1}px", x - r, y - r, 2.0 * r, 2.0 * r)
                ></div>
            }
        })
    };
    let zone_count = {
        let zones = zones_for_tools.clone();
        move || {
            zones
                .as_ref()
                .map(|z| {
                    z.zones()
                        .with(|l| l.iter().filter(|z| !z.geometry.is_empty()).count())
                })
                .unwrap_or(0)
                .to_string()
        }
    };
    let zone_area = {
        let zones = zones_for_tools.clone();
        move || {
            zones
                .as_ref()
                .and_then(|z| {
                    let active = z.active().get()?;
                    z.zones().with(|l| {
                        l.iter()
                            .find(|z| z.uid == active)
                            .map(|z| format!("{:.0}", z.geometry.area()))
                    })
                })
                .unwrap_or_default()
        }
    };

    // Text around the image.
    let first_instance = move |pick: fn(&SlideData) -> Vec<String>| {
        move || {
            slide
                .get()
                .and_then(Result::ok)
                .map(|s| pick(&s))
                .unwrap_or_default()
        }
    };
    let top_left = first_instance(|s| {
        let Some(m) = s.first_instance() else {
            return Vec::new();
        };
        let text = |tag| m.raw.str(tag).unwrap_or_default();
        [
            format_person_name(&text(tags::PATIENT_NAME)),
            text(tags::PATIENT_ID),
            format_da(&text(tags::STUDY_DATE)),
        ]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect()
    });
    let top_right = first_instance(|s| {
        let Some(m) = s.first_instance() else {
            return Vec::new();
        };
        [tags::STUDY_DESCRIPTION, tags::SERIES_DESCRIPTION]
            .into_iter()
            .filter_map(|tag| m.raw.str(tag).filter(|t| !t.is_empty()))
            .collect()
    });
    let level_text = move || {
        let levels = pyramid()?.pyramid.levels.len();
        let shown = level.get()?;
        Some(trf(
            "Niveau {n}/{total}",
            &[
                ("n", (shown + 1).to_string()),
                ("total", levels.to_string()),
            ],
        ))
    };
    // mm per CSS pixel, when the slide's spacing is believable.
    let mm_per_css_px = move || {
        let spacing = pyramid()?.pyramid.spacing_mm?;
        let scale = state.with(|s| s.camera.map(|c| c.scale))?;
        Some(spacing * device_pixel_ratio() / scale)
    };
    let magnification_text = move || {
        let m = magnification(mm_per_css_px()?);
        let m = if m >= 10.0 {
            format!("{m:.0}")
        } else {
            format!("{m:.1}")
        };
        Some(trf("Grossissement ×{m}", &[("m", m)]))
    };
    let scale = move || -> Option<(f64, String)> {
        Some(scale_bar(mm_per_css_px()?, SCALE_BAR_PX)).filter(|(px, _)| *px > 0.0)
    };
    let css_scale = move || state.with(|s| s.camera.map(|c| c.scale / device_pixel_ratio()));
    let series_number = move || {
        let slide = pyramid()?;
        slide
            .first_instance()?
            .raw
            .i32(tags::SERIES_NUMBER)
            .map(|n| n.to_string())
    };
    // A server that refused to transcode tiles without a local decoder.
    let refusal = {
        let store = store.clone();
        move || {
            store.version();
            store
                .refusal()
                .map(|e| trf("Image illisible : {e}", &[("e", e)]))
        }
    };
    let status = {
        let refusal = refusal.clone();
        move || -> Option<String> {
            match slide.get() {
                None => Some(tr("Chargement de la lame…").to_owned()),
                Some(Err(e)) => Some(e),
                Some(Ok(_)) => error.get().or_else(&refusal),
            }
        }
    };

    view! {
        <div
            class="viewport slide-viewport"
            data-testid=format!("viewport-{index}")
            data-wsi="true"
            data-wsi-level=move || level.get().map(|l| l.to_string()).unwrap_or_default()
            data-wsi-levels=move || pyramid().map(|s| s.pyramid.levels.len().to_string()).unwrap_or_default()
            data-tiles-visible=move || tiles_visible.get().to_string()
            data-tiles-loaded=move || tiles_loaded.get().to_string()
            data-scale=move || css_scale().map(|s| format!("{s:.6}")).unwrap_or_default()
            data-center=move || state.with(|s| s.camera.map(|c| format!("{:.2},{:.2}", c.center.0, c.center.1)).unwrap_or_default())
            data-rendered=move || rendered.get().to_string()
            data-invert=move || state.with(|s| s.invert).to_string()
            data-series-number=series_number
            data-zones=zone_count
            data-zone-area=zone_area
            data-frames={
                let store = store.clone();
                move || {
                    store.version();
                    store.frames_label()
                }
            }
            data-frames-syntax={
                let store = store.clone();
                move || {
                    store.version();
                    store.stored_syntax().unwrap_or_default()
                }
            }
            data-draw-ms=move || debug.then(|| format!("{:.3}", draw_ms.get()))
        >
            <canvas
                node_ref=canvas_ref
                on:pointerdown=on_pointer_down
                on:pointermove=on_pointer_move
                on:pointerup=on_pointer_up.clone()
                on:pointercancel=on_pointer_up
                on:pointerleave=move |_| cursor.set(None)
                on:wheel=on_wheel
                on:contextmenu=|ev| ev.prevent_default()
            ></canvas>
            <SlideOverlay
                zones=zones_for_tools.clone()
                annotations=annotations
                series_uid=store.series_uid().to_owned()
                view=layer_view
                draft=draft.into()
                contour=contour.into()
                label_of=label_of
            />
            {brush_cursor}
            <div class="overlay top-left" data-testid="overlay-tl">
                {move || top_left().into_iter().map(|line| view! { <div>{line}</div> }).collect_view()}
            </div>
            <div class="overlay top-right" data-testid="overlay-tr">
                {move || top_right().into_iter().map(|line| view! { <div>{line}</div> }).collect_view()}
            </div>
            <div class="overlay bottom-left" data-testid="overlay-bl">
                {move || level_text().map(|t| view! { <div data-testid="slide-level">{t}</div> })}
            </div>
            <div class="overlay bottom-right" data-testid="overlay-br">
                {move || magnification_text().map(|t| view! { <div data-testid="slide-magnification">{t}</div> })}
            </div>
            {move || {
                scale().map(|(px, label)| {
                    view! {
                        <div class="scale-bar" data-testid="scale-bar" style=format!("width: {px:.0}px")>
                            <span>{label}</span>
                        </div>
                    }
                })
            }}
            {move || status().map(|text| {
                let failed = matches!(slide.get(), Some(Err(_)))
                    || error.with(Option::is_some)
                    || refusal().is_some();
                view! { <div class="viewport-status" class:error=failed>{text}</div> }
            })}
            {
                let store = store.clone();
                move || crate::components::viewport::frames_fallback(&store)
            }
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::study::InstanceMeta;
    use serde_json::json;

    /// Square TILED_FULL pyramid of `sizes`, tiles of 256.
    fn pyramid(sizes: &[u32]) -> Pyramid {
        let instances: Vec<InstanceMeta> = sizes
            .iter()
            .enumerate()
            .map(|(i, &size)| {
                let n = size.div_ceil(256);
                let v = json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": ["2"]},
                    "00080018": {"vr": "UI", "Value": [format!("i{i}")]},
                    "00080016": {"vr": "UI", "Value": [oxideviewer_core::wsi::VL_WSI_SOP_CLASS]},
                    "00280008": {"vr": "IS", "Value": [(n * n).to_string()]},
                    "00280010": {"vr": "US", "Value": [256]},
                    "00280011": {"vr": "US", "Value": [256]},
                    "00280100": {"vr": "US", "Value": [8]},
                    "00480006": {"vr": "UL", "Value": [size]},
                    "00480007": {"vr": "UL", "Value": [size]},
                    "00209311": {"vr": "CS", "Value": ["TILED_FULL"]}
                });
                InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
            })
            .collect();
        Pyramid::from_instances(&instances).unwrap()
    }

    #[test]
    fn wanted_tiles_start_with_the_background_then_finer_levels() {
        let p = pyramid(&[4096, 2048, 1024, 512]);
        let camera = Camera2D {
            center: (2048.0, 2048.0),
            scale: 1.0,
            pixel_aspect: 1.0,
            quarter_turns: 0,
            flip_h: false,
            flip_v: false,
        };
        let wanted = wanted_tiles(&p, 0, &camera, (512.0, 512.0));
        let levels: Vec<usize> = wanted.iter().map(|&id| p.locate(id).unwrap().0).collect();
        // Coarsest whole (4 tiles), then every level in view, coarse to fine.
        assert_eq!(&levels[..4], &[3, 3, 3, 3]);
        assert!(levels.windows(2).all(|w| w[0] >= w[1]), "{levels:?}");
        assert!(levels.contains(&2) && levels.contains(&1));
        assert_eq!(*levels.last().unwrap(), 0);
        // At the coarsest level, nothing more than the background.
        assert_eq!(
            wanted_tiles(&p, 3, &camera, (512.0, 512.0)),
            p.level_tiles(3)
        );
    }
}
