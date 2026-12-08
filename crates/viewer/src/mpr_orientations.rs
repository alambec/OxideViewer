//! Orientation of the MPR planes of each base series (BF-04, EF-04.1 and EF-04.4).
//!
//! The workspace keeps one `MprOrientation` per base series (`MprOrientations`, created
//! under its `Owner`, kept while the MPR is closed). An effect pushes it into the virtual
//! stores `mpr:<plane>:<base>` (`SeriesStore::set_orientation`): a plane whose grid changes
//! makes its stack again, under a new generation. In the same run, the measurements drawn on
//! those planes go onto the image they lie on now (or off the slices: `relocate`), and the
//! cells showing a plane that changed go to the image through the crosshair, so that the
//! « défilement → réticule » effect finds nothing to move. The crosshair effects go through
//! `mpr::index_of` / `move_to_index` on each store's current grid.
//!
//! With `?debug=1`, `install_debug_hooks` gives the e2e a way to turn the planes before the
//! handles of task 7: `window.oxideviewerSetMprOrientation(base, angleDeg, view)`, and to find
//! a patient point on screen: `window.oxideviewerMprPlane(cell)`,
//! `window.oxideviewerWorldToCss(cell, x, y, z)`; and the CPU oracle of a cell's pixels,
//! `window.oxideviewerMprOracle(cell, x, y)` (`mpr_oracle`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use leptos::prelude::*;
use oxideviewer_core::annotation::{Annotation, MprPlaneRef, world_to_image};
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::mpr::{
    GridScale, MprOrientation, index_of, move_to_index, plane_box_polygon, plane_grid,
};
use oxideviewer_core::volume::{MprPlane, Volume};
use send_wrapper::SendWrapper;

use crate::annotations::AnnotationStore;
use crate::components::layout::MAX_CELLS;
use crate::components::viewport::{Crosshair, ViewState};
use crate::data::SeriesStore;
use crate::fusion::mpr_source;
use crate::reports;

/// The workspace's stores by series UID.
pub type Stores = SendWrapper<Rc<RefCell<HashMap<String, SeriesStore>>>>;

/// Orientation of the MPR planes of each base series (by its series UID); the identity
/// when none is kept. While a rotation handle of the crosshair is dragged (BF-04 task 7), the
/// orientation it gives is previewed (`set_preview`): the planes of that base show it at a
/// reduced resolution, their stacks are made again once, on release (`set`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MprOrientations {
    kept: RwSignal<HashMap<String, MprOrientation>>,
    preview: RwSignal<Option<(String, MprOrientation)>>,
}

impl Default for MprOrientations {
    fn default() -> Self {
        MprOrientations::new()
    }
}

impl MprOrientations {
    /// Created under the workspace's `Owner`: it outlives the cells.
    pub fn new() -> MprOrientations {
        MprOrientations {
            kept: RwSignal::new(HashMap::new()),
            preview: RwSignal::new(None),
        }
    }

    /// The orientation of `base`'s planes. Untracked.
    pub fn get_untracked(&self, base: &str) -> MprOrientation {
        self.kept
            .try_with_untracked(|map| map.get(base).copied())
            .flatten()
            .unwrap_or_default()
    }

    /// The orientation `base`'s planes show: the previewed one while a handle is dragged,
    /// else the kept one. Tracked.
    pub fn shown(&self, base: &str) -> MprOrientation {
        let previewed = self
            .preview
            .try_with(|p| p.as_ref().filter(|(b, _)| b == base).map(|(_, o)| *o))
            .flatten();
        previewed.unwrap_or_else(|| {
            self.kept
                .try_with(|map| map.get(base).copied())
                .flatten()
                .unwrap_or_default()
        })
    }

    /// Every kept orientation. Tracked.
    pub fn all(&self) -> HashMap<String, MprOrientation> {
        self.kept.get()
    }

    /// The orientation previewed, with its base. Tracked.
    pub fn preview(&self) -> Option<(String, MprOrientation)> {
        self.preview.try_get().flatten()
    }

    /// Previews `orientation` on `base`'s planes (`None`: stops), keeping their stacks.
    pub fn set_preview(&self, preview: Option<(String, MprOrientation)>) {
        let preview = preview.map(|(b, o)| (b, o.orthonormalized()));
        if self.preview.try_with_untracked(|p| *p != preview) == Some(true) {
            self.preview.try_set(preview);
        }
    }

    /// Turns `base`'s planes to `orientation` (renormalised; the identity is not kept).
    pub fn set(&self, base: &str, orientation: MprOrientation) {
        let orientation = orientation.orthonormalized();
        let current = self.get_untracked(base);
        if current == orientation {
            return;
        }
        self.kept.try_update(|map| {
            if orientation.is_identity() {
                map.remove(base);
            } else {
                map.insert(base.to_owned(), orientation);
            }
        });
    }

    /// Gives `base`'s planes back their orientation of origin (`R`); whether they were turned.
    pub fn reset(&self, base: &str) -> bool {
        let turned = !self.get_untracked(base).is_identity();
        if turned {
            self.set(base, MprOrientation::IDENTITY);
        }
        turned
    }

    /// The orientation showing the plane of a measurement (`MprOrientation::aligned_to`: the
    /// current one when it already shows it) given to `base`, `volume` its volume.
    pub fn align(&self, base: &str, volume: &Volume, plane: &MprPlaneRef) {
        if let Some(o) = self.get_untracked(base).aligned_to(volume, plane) {
            self.set(base, o);
        }
    }
}

/// The MPR stores of `stores`, with the series UID of their base.
fn mpr_stores(stores: &Stores) -> Vec<(String, SeriesStore)> {
    stores
        .borrow()
        .values()
        .filter(|s| s.mpr().is_some())
        .map(|s| (s.source_store().series_uid().to_owned(), s.clone()))
        .collect()
}

/// The store a cell shows, if any.
fn cell_store(
    stores: &Stores,
    assignments: RwSignal<Vec<Option<String>>>,
    cell: usize,
) -> Option<SeriesStore> {
    let uid = assignments
        .try_with_untracked(|a| a.get(cell).cloned().flatten())
        .flatten()?;
    stores.borrow().get(&uid).cloned()
}

/// Whether `a` lies on an MPR plane of `base` (drawn on one, or read back while the MPR was
/// closed): what `relocate` moves.
fn on_planes_of(a: &Annotation, base: &str) -> bool {
    a.unplaced.is_none()
        && a.mpr_plane
            .as_ref()
            .is_some_and(|p| p.base_series_uid == base)
        && (a.is_off_slice()
            || (a.series_uid.starts_with("mpr:") && mpr_source(&a.series_uid) == base))
}

/// Puts the measurements lying on MPR planes of `base` onto the image of `planes` (its
/// virtual stores, by series UID) they lie on now (`reports::move_onto`: its own plane first,
/// then the others); one lying on none goes off the slices, on `base_stack` (as when read
/// back while the MPR is closed), until a plane shows it again. Their stored state is kept
/// (`AnnotationStore::relocate`).
pub fn relocate(
    annotations: AnnotationStore,
    base: &str,
    base_stack: Option<&oxideviewer_core::stack::ImageStack>,
    planes: &[(String, std::sync::Arc<oxideviewer_core::stack::ImageStack>)],
) {
    let moving: Vec<Annotation> = annotations
        .list
        .try_with_untracked(|list| {
            list.iter()
                .filter(|a| on_planes_of(a, base))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for a in moving {
        let own = a
            .mpr_plane
            .as_ref()
            .map(|p| format!("mpr:{}:{base}", p.plane_name))
            .unwrap_or_default();
        let mut order: Vec<&(String, _)> = planes
            .iter()
            .filter(|(uid, _)| *uid == a.series_uid)
            .collect();
        order.extend(
            planes
                .iter()
                .filter(|(uid, _)| *uid == own && *uid != a.series_uid),
        );
        order.extend(
            planes
                .iter()
                .filter(|(uid, _)| *uid != own && *uid != a.series_uid),
        );
        let mut moved = a.clone();
        let onto = order
            .into_iter()
            .any(|(uid, stack)| reports::move_onto(&mut moved, uid, stack));
        if !onto {
            if !a.series_uid.starts_with("mpr:") {
                continue;
            }
            // Off the slices, at the slice level of its centre (what the list shows).
            let Some(stack) = base_stack.filter(|s| !s.is_empty()) else {
                continue;
            };
            let slice = oxideviewer_core::annotation::centroid(&a.points)
                .and_then(|c| reports::nearest_frame(stack, c, None))
                .unwrap_or(0);
            moved.series_uid = base.to_owned();
            moved.slice = slice;
            moved.sop_uid = stack.meta(slice).sop_instance_uid.clone();
            moved.frame = stack.frames[slice].frame;
        }
        if moved != a {
            annotations.relocate(a.id, |b| {
                b.series_uid.clone_from(&moved.series_uid);
                b.slice = moved.slice;
                b.sop_uid.clone_from(&moved.sop_uid);
                b.frame = moved.frame;
            });
        }
    }
}

/// The measurements on the planes of `base` relocated onto its open virtual stores.
pub fn relocate_onto_open_planes(annotations: AnnotationStore, base: &str, stores: &Stores) {
    let planes: Vec<(String, std::sync::Arc<oxideviewer_core::stack::ImageStack>)> =
        mpr_stores(stores)
            .into_iter()
            .filter(|(b, _)| b == base)
            .filter_map(|(_, s)| Some((s.series_uid().to_owned(), s.stack_untracked()?.ok()?)))
            .collect();
    let base_stack = stores
        .borrow()
        .get(base)
        .and_then(|s| s.stack_untracked())
        .and_then(Result::ok);
    relocate(annotations, base, base_stack.as_deref(), &planes);
}

/// The effects linking the crosshair, the MPR cells and the orientations:
/// - the orientations into the virtual stores (a `Memo` of them is tracked), their
///   measurements relocated and the cells of a plane that changed on the crosshair's image;
/// - the crosshair into the MPR cells: each shows the image of its grid through it;
/// - a scrolled MPR cell into the crosshair, moved along its plane's normal.
pub fn crosshair_effects(
    crosshair: RwSignal<Option<Crosshair>>,
    states: [RwSignal<ViewState>; MAX_CELLS],
    assignments: RwSignal<Vec<Option<String>>>,
    stores: Stores,
    orientations: MprOrientations,
    annotations: AnnotationStore,
) {
    let kept = Memo::new(move |_| orientations.all());
    let preview = Memo::new(move |_| orientations.preview());
    Effect::new({
        let stores = stores.clone();
        move |_| {
            let kept = kept.get();
            let preview = preview.get();
            let mut changed: HashSet<String> = HashSet::new();
            let point = crosshair
                .try_with_untracked(|c| c.as_ref().map(|c| c.point))
                .flatten();
            for (base, store) in mpr_stores(&stores) {
                let orientation = kept.get(&base).copied().unwrap_or_default();
                if store.set_orientation(orientation) {
                    changed.insert(base.clone());
                }
                // After the stack: a released handle leaves the new images, never the old.
                let previewed = preview
                    .as_ref()
                    .filter(|(b, _)| *b == base)
                    .zip(point)
                    .map(|((_, o), p)| (*o, p));
                store.set_preview(previewed);
            }
            if changed.is_empty() {
                return;
            }
            for base in &changed {
                relocate_onto_open_planes(annotations, base, &stores);
            }
            for (cell, state) in states.iter().enumerate() {
                let Some(store) = cell_store(&stores, assignments, cell) else {
                    continue;
                };
                if !changed.contains(store.source_store().series_uid()) {
                    continue;
                }
                let (Some((_, volume, grid)), Some(Ok(stack))) =
                    (store.mpr(), store.stack_untracked())
                else {
                    continue;
                };
                let len = stack.len();
                let through = point.and_then(|p| index_of(&volume, &grid, p));
                state.try_update(|s| {
                    s.len = len;
                    let slice = through.or(s.slice).unwrap_or(len / 2);
                    s.slice = Some(slice.min(len.saturating_sub(1)));
                });
            }
        }
    });
    // The crosshair moved: every MPR cell on the image through it.
    Effect::new({
        let stores = stores.clone();
        move |_| {
            let Some(moved) = crosshair.get() else {
                return;
            };
            let point = moved.point;
            for (cell, state) in states.iter().enumerate() {
                // Never the planes of another frame of reference (BF-06).
                if let Some((_, volume, grid)) = cell_store(&stores, assignments, cell)
                    .filter(|s| moved.reaches(s))
                    .and_then(|s| s.mpr())
                    && let Some(index) = index_of(&volume, &grid, point)
                    && state.with_untracked(|s| s.slice) != Some(index)
                {
                    state.update(|s| s.slice = Some(index));
                }
            }
        }
    });
    // An MPR cell scrolled: the crosshair along its plane's normal. Only
    // the planes the crosshair reaches (BF-06): a plane of another frame of
    // reference neither moves it nor carries it into its own space (the
    // crosshair goes there when it is set on one of its views).
    Effect::new(move |_| {
        for (cell, state) in states.iter().enumerate() {
            let Some(index) = state.with(|s| s.slice) else {
                continue;
            };
            if let Some(store) = cell_store(&stores, assignments, cell)
                && let Some((_, volume, grid)) = store.mpr()
                && let Some(point) = crosshair
                    .with_untracked(|c| c.as_ref().filter(|c| c.reaches(&store)).map(|c| c.point))
                && index_of(&volume, &grid, point) != Some(index)
                && index < grid.count(&volume)
            {
                let point = move_to_index(&volume, &grid, point, index);
                crosshair.set(Some(Crosshair::on(&store, point)));
            }
        }
    });
}

/// The slab each MPR plane shown in a cell sees through (BF-04 task 8): its thickness in mm by
/// store UID (`mpr:<plane>:<base>`; that of the first cell showing it), only for a slab of two
/// images at least, as the cell draws it. Given to the cells as a context: the crosshair of
/// the other planes of the base draws it as two thin strokes about the plane's line.
#[derive(Debug, Clone, Copy)]
pub struct MprSlabs(Memo<HashMap<String, f64>>);

impl MprSlabs {
    /// Of the first `cells` cells of the workspace.
    pub fn new(
        states: [RwSignal<ViewState>; MAX_CELLS],
        assignments: RwSignal<Vec<Option<String>>>,
        cells: Signal<usize>,
        stores: Stores,
    ) -> MprSlabs {
        MprSlabs(Memo::new(move |_| {
            let mut slabs = HashMap::new();
            for (cell, state) in states.iter().enumerate().take(cells.get()) {
                let Some(uid) = assignments.with(|a| a.get(cell).cloned().flatten()) else {
                    continue;
                };
                if !uid.starts_with("mpr:") || slabs.contains_key(&uid) {
                    continue;
                }
                let (Some(slice), Some(slab)) = state.with(|s| (s.slice, s.slab)) else {
                    continue;
                };
                let Some(store) = stores.borrow().get(&uid).cloned() else {
                    continue;
                };
                // Its images change with the orientation.
                store.mpr_generation();
                if store.slab_frames(slice, slab).len() >= 2 {
                    slabs.insert(uid, slab.thickness_mm);
                }
            }
            slabs
        }))
    }

    /// The thickness of the slab the store `uid` shows, tracked.
    pub fn thickness(&self, uid: &str) -> Option<f64> {
        self.0.try_with(|m| m.get(uid).copied()).flatten()
    }
}

/// Where an MPR plane shown in a cell cuts the volume of its base (BF-04 task 8): drawn in the
/// 3D of that base (« MPR + 3D »), in the colour of the plane.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaneOutline {
    /// Series UID of the base.
    pub base: String,
    pub plane: MprPlane,
    /// The polygon (`mpr::plane_box_polygon`), in patient space.
    pub points: Vec<Vec3>,
}

/// The outlines of the MPR planes shown in the first `cells` cells, while a cell shows a 3D:
/// the image of each plane through the crosshair under the orientation its base shows
/// (`MprOrientations::shown`: a rotation handle being dragged moves them live).
pub fn plane_outlines(
    crosshair: RwSignal<Option<Crosshair>>,
    assignments: RwSignal<Vec<Option<String>>>,
    cells: Signal<usize>,
    stores: Stores,
    orientations: MprOrientations,
) -> Memo<Vec<PlaneOutline>> {
    Memo::new(move |_| {
        let cells = cells.get();
        let shown: Vec<String> = assignments.with(|a| {
            let shown: Vec<&String> = a.iter().take(cells).flatten().collect();
            if !shown.iter().any(|uid| uid.starts_with("vrt:")) {
                return Vec::new();
            }
            let mut planes: Vec<String> = shown
                .into_iter()
                .filter(|uid| uid.starts_with("mpr:"))
                .cloned()
                .collect();
            planes.sort();
            planes.dedup();
            planes
        });
        if shown.is_empty() {
            return Vec::new();
        }
        let Some(point) = crosshair.with(|c| c.as_ref().map(|c| c.point)) else {
            return Vec::new();
        };
        shown
            .iter()
            .filter_map(|uid| {
                let store = stores.borrow().get(uid).cloned()?;
                let (plane, volume, _) = store.mpr()?;
                let base = store.source_store().series_uid().to_owned();
                let orientation = orientations.shown(&base);
                let grid = plane_grid(&volume, &orientation, plane, GridScale::Full);
                let index = index_of(&volume, &grid, point)?;
                let points = plane_box_polygon(&volume, &grid, index);
                (!points.is_empty()).then_some(PlaneOutline {
                    base,
                    plane,
                    points,
                })
            })
            .collect()
    })
}

/// Installs the test hooks of `?debug=1` (see the module's documentation), once per page.
pub fn install_debug_hooks(
    orientations: MprOrientations,
    states: [RwSignal<ViewState>; MAX_CELLS],
    assignments: RwSignal<Vec<Option<String>>>,
    stores: Stores,
) {
    use wasm_bindgen::JsValue;
    use wasm_bindgen::prelude::Closure;
    crate::mpr_oracle::install(states, assignments, stores.clone());
    let set = {
        let stores = stores.clone();
        Closure::<dyn Fn(JsValue, f64, JsValue) -> bool>::new(
            move |base: JsValue, angle_deg: f64, view: JsValue| {
                let planes = mpr_stores(&stores);
                let base = base
                    .as_string()
                    .or_else(|| planes.first().map(|(b, _)| b.clone()));
                let Some(base) = base else {
                    return false;
                };
                let view = view
                    .as_string()
                    .and_then(|v| MprPlane::from_name(&v))
                    .unwrap_or(MprPlane::Axial);
                let Some((_, volume, _)) = planes
                    .iter()
                    .find(|(b, _)| *b == base)
                    .and_then(|(_, s)| s.mpr())
                else {
                    return false;
                };
                if !angle_deg.is_finite() {
                    return false;
                }
                let o = MprOrientation::IDENTITY.rotated(&volume, view, angle_deg.to_radians());
                orientations.set(&base, o);
                true
            },
        )
    };
    // The plane of the image a cell shows: `{position, right, down, normal, slice, total}`.
    let plane = {
        let stores = stores.clone();
        Closure::<dyn Fn(f64) -> JsValue>::new(move |cell: f64| {
            let cell = cell as usize;
            let Some(store) = (cell < MAX_CELLS)
                .then(|| cell_store(&stores, assignments, cell))
                .flatten()
            else {
                return JsValue::NULL;
            };
            let (Some(Ok(stack)), Some(slice)) = (
                store.stack_untracked(),
                states[cell].try_with_untracked(|s| s.slice).flatten(),
            ) else {
                return JsValue::NULL;
            };
            let Some(p) = stack.plane(slice) else {
                return JsValue::NULL;
            };
            let v = |v: Vec3| [v.x, v.y, v.z];
            let json = serde_json::json!({
                "position": v(p.position),
                "right": v(p.row_cosines),
                "down": v(p.col_cosines),
                "normal": v(p.normal()),
                "spacing": [p.col_spacing, p.row_spacing],
                "slice": slice,
                "total": stack.len(),
            });
            js_sys::JSON::parse(&json.to_string()).unwrap_or(JsValue::NULL)
        })
    };
    // CSS position, relative to the canvas of a cell, of a patient point on its image.
    let to_css = Closure::<dyn Fn(f64, f64, f64, f64) -> JsValue>::new(
        move |cell: f64, x: f64, y: f64, z: f64| {
            let cell = cell as usize;
            let Some(store) = (cell < MAX_CELLS)
                .then(|| cell_store(&stores, assignments, cell))
                .flatten()
            else {
                return JsValue::NULL;
            };
            let state = states[cell].try_get_untracked().unwrap_or_default();
            let (Some(Ok(stack)), Some(slice), Some(camera)) =
                (store.stack_untracked(), state.slice, state.camera)
            else {
                return JsValue::NULL;
            };
            let canvas = leptos::prelude::document()
                .query_selector(&format!("[data-testid=\"viewport-{cell}\"] canvas"))
                .ok()
                .flatten();
            let Some(canvas) = canvas.and_then(|c| {
                use wasm_bindgen::JsCast;
                c.dyn_into::<web_sys::HtmlCanvasElement>().ok()
            }) else {
                return JsValue::NULL;
            };
            let view = (f64::from(canvas.width()), f64::from(canvas.height()));
            let dpr = leptos::prelude::window().device_pixel_ratio();
            let image = world_to_image(stack.plane(slice).as_ref(), Vec3::new(x, y, z));
            let s = camera.image_to_screen(image, view);
            js_sys::Float64Array::from(&[s.0 / dpr, s.1 / dpr][..]).into()
        },
    );
    let window = leptos::prelude::window();
    let _ = js_sys::Reflect::set(
        &window,
        &"oxideviewerSetMprOrientation".into(),
        set.as_ref(),
    );
    let _ = js_sys::Reflect::set(&window, &"oxideviewerMprPlane".into(), plane.as_ref());
    let _ = js_sys::Reflect::set(&window, &"oxideviewerWorldToCss".into(), to_css.as_ref());
    // Replaced by the next workspace's: the previous ones are dropped with their page.
    set.forget();
    plane.forget();
    to_css.forget();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::test_axial_stack;
    use oxideviewer_core::annotation::{AnnotationKind, image_to_world};
    use oxideviewer_core::mpr::{GridScale, plane_grid};
    use oxideviewer_core::stack::ImageStack;
    use oxideviewer_core::volume::reslice_stack_grid;
    use std::sync::Arc;

    /// The three planes of `volume` under `o`, as the virtual stores of base `2` name them.
    fn planes(
        volume: &Volume,
        base: &ImageStack,
        o: &MprOrientation,
    ) -> Vec<(String, Arc<ImageStack>)> {
        MprPlane::ALL
            .iter()
            .map(|&plane| {
                let grid = plane_grid(volume, o, plane, GridScale::Full);
                (
                    format!("mpr:{plane:?}:2"),
                    Arc::new(reslice_stack_grid(volume, &grid, base.meta(0), 7)),
                )
            })
            .collect()
    }

    #[test]
    fn measurements_follow_turned_planes() {
        let base = test_axial_stack(32, 16);
        let frames: Vec<Vec<f32>> = (0..16).map(|_| vec![0.0; 32 * 32]).collect();
        let views: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        let volume = Volume::from_stack(&base, &views, usize::MAX).unwrap();
        let identity = planes(&volume, &base, &MprOrientation::IDENTITY);
        // A length drawn on image 10 of the coronal plane at the identity.
        let coronal = identity[1].1.clone();
        let plane = coronal.plane(10).unwrap();
        let store = AnnotationStore::new();
        let id = store.add(Annotation {
            kind: AnnotationKind::Length,
            series_uid: "mpr:Coronal:2".into(),
            sop_uid: coronal.meta(10).sop_instance_uid.clone(),
            frame: 1,
            slice: 10,
            points: vec![
                image_to_world(Some(&plane), (8.0, 4.0)),
                image_to_world(Some(&plane), (20.0, 4.0)),
            ],
            mpr_plane: Some(reports::mpr_plane_ref("2", "Coronal", &plane)),
            ..Annotation::default()
        });
        store.mark_saved(&[id]);
        // The planes turned by 30° in the axial view: on none of them, off the slices.
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.5);
        relocate(store, "2", Some(&base), &planes(&volume, &base, &turned));
        let a = store.get(id).unwrap();
        assert!(a.is_off_slice());
        assert_eq!(a.series_uid, "2");
        assert_eq!(a.sop_uid, base.meta(a.slice).sop_instance_uid);
        // Back at the identity: on image 10 of the coronal plane again, still stored.
        relocate(store, "2", Some(&base), &identity);
        let a = store.get(id).unwrap();
        assert_eq!((a.series_uid.as_str(), a.slice), ("mpr:Coronal:2", 10));
        assert!(!store.has_unsaved());
        // Turned in the coronal view: the coronal images stay, so does the measurement.
        let in_view = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Coronal, 0.5);
        let kept = planes(&volume, &base, &in_view);
        relocate(store, "2", Some(&base), &kept);
        let a = store.get(id).unwrap();
        assert_eq!((a.series_uid.as_str(), a.slice), ("mpr:Coronal:2", 10));
    }
}
