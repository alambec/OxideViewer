//! The MPR crosshair and its handles (BF-04, EF-04.1; decision 6 of the BF-04 plan).
//!
//! - **Lines.** Each MPR cell draws the two other planes of its base series where they cut
//!   its image: a line through the crosshair point, along `n_view × n_other`, clipped to the
//!   cell, in the colour of the plane it stands for (`crosshair-line-<plane>`, its screen angle
//!   in `data-angle`, CSS tokens `--plane-axial`, `--plane-coronal`, `--plane-sagittal`). The
//!   cell's border takes the colour of its own plane (`data-plane` of `div.viewport`).
//! - **Handles**, shown and active with the crosshair tool only: a square on the point
//!   (`crosshair-centre`) moves it; two dots on each line (`crosshair-rotate-<plane>-<0|1>`),
//!   `HANDLE_AT` of the cell's half-diagonal from the point, turn the two other planes about the
//!   view's normal (`mpr::rotation_from_drag`, Shift snapping the angle turned since the press to
//!   `SNAP_DEG`), kept `EDGE_MARGIN_PX` inside the cell (a narrow cell's slice bar); a line
//!   clicked without moving (`CLICK_SLOP_PX`) puts the point there, as elsewhere; a press on a line elsewhere moves the plane it stands for along its normal.
//!   Their targets are at least 12 CSS pixels wide (`CENTRE_HALF_PX`, `HANDLE_RADIUS_PX`, the
//!   viewport's touch tolerance for a finger). The press is hit-tested here
//!   (`CrosshairGrip::press`) from the viewport's own pointer and touch handlers: a pinch never
//!   starts it (`touch::TouchTracker`).
//! - **A rotation** is previewed while it is dragged (`MprOrientations::set_preview`): the
//!   planes it turns show their image through the crosshair at a reduced resolution and without
//!   slab (`SeriesStore::set_preview`, `mpr_preview`, drawn by `draw_preview` with the camera
//!   carried over, `mpr::carried_camera`), the corner says « Aperçu » and the viewport
//!   `data-mpr-preview`; on release the orientation is kept (`MprOrientations::set`) and the
//!   stacks are made again once, their full images computed in steps. Escape cancels the drag
//!   in progress (`MprHandles::cancel`): the orientation or the point of before the press.
//! - **Slabs** (BF-04 task 8): the line of a plane whose cell shows a slab has two thin strokes
//!   parallel to it at ∓thickness / 2 (`slab_strokes`, `crosshair-slab-<plane>-<0|1>`, paths
//!   drawn after the lines), following the orientation shown (a rotation being dragged too).
//! - **Keys** (`rotation_step`): with the crosshair tool on an MPR cell, the keys of the
//!   plane rotations (`[` / `]` by default, `crate::keymap`) turn by ∓`KEY_STEP_DEG`, with
//!   Shift by ∓`FINE_KEY_STEP_DEG` (`]` clockwise on the screen).

use std::sync::Arc;

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::camera::Camera2D;
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::mpr::{
    GridScale, MprOrientation, carried_camera, index_of, move_to_index, plane_grid,
    rotation_from_drag,
};
use oxideviewer_core::pr::display_inverted;
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::Photometric;
use oxideviewer_core::volume::{MprPlane, Volume};
use send_wrapper::SendWrapper;

use crate::components::annotation_layer::LayerView;
use crate::components::viewport::{Crosshair, Tool, ViewState};
use crate::data::{MprPreview, SeriesStore};
use crate::i18n::tr;
use crate::keymap::KeyAction;
use crate::mpr_orientations::{MprOrientations, MprSlabs};
use crate::render::{FrameKey, GlRenderer};

/// Half the side of the centre square's target, CSS pixels.
pub const CENTRE_HALF_PX: f64 = 6.0;
/// Radius of a rotation dot's target, CSS pixels.
pub const HANDLE_RADIUS_PX: f64 = 6.0;
/// Distance of the rotation dots from the point, in the cell's half-diagonal.
pub const HANDLE_AT: f64 = 0.35;
/// Least distance of a rotation dot from the cell's edge, CSS pixels, when the cell leaves
/// room for it (else half-way to the edge).
pub const EDGE_MARGIN_PX: f64 = 32.0;
/// Travel within which a press on a line is a click (the point goes there), CSS pixels.
pub const CLICK_SLOP_PX: f64 = 3.0;
/// Step of a rotation dragged with Shift, degrees.
pub const SNAP_DEG: f64 = 15.0;
/// Rotation of `[` / `]`, degrees.
pub const KEY_STEP_DEG: f64 = 5.0;
/// Rotation of Shift + `[` / `]`, degrees.
pub const FINE_KEY_STEP_DEG: f64 = 1.0;

/// Name of a plane in test ids, `data-plane` and CSS classes.
pub fn plane_key(plane: MprPlane) -> &'static str {
    match plane {
        MprPlane::Axial => "axial",
        MprPlane::Coronal => "coronal",
        MprPlane::Sagittal => "sagittal",
    }
}

/// One crosshair line on the screen (CSS pixels of the cell).
#[derive(Debug, Clone, PartialEq)]
pub struct CrosshairLine {
    /// The plane it stands for.
    pub plane: MprPlane,
    pub from: (f64, f64),
    pub to: (f64, f64),
    /// Screen angle of the line, degrees in `[0, 180)`, clockwise from the rows (y down).
    pub angle_deg: f64,
    /// The two rotation dots: left of the point (above it on a vertical line), then right.
    pub handles: [(f64, f64); 2],
}

/// The crosshair of a cell: its point and lines on the screen.
#[derive(Debug, Clone, PartialEq)]
pub struct CrosshairGeometry {
    pub centre: (f64, f64),
    pub lines: Vec<CrosshairLine>,
}

/// What a press grabs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Grip {
    Centre,
    /// Dot `1` of the line of a plane.
    Rotate(MprPlane, usize),
    /// The line of a plane, away from its dots.
    Line(MprPlane),
}

/// The part of the line through `centre` along `direction` inside `[0, w] × [0, h]`.
pub fn clip_line(
    centre: (f64, f64),
    direction: (f64, f64),
    size: (f64, f64),
) -> Option<((f64, f64), (f64, f64))> {
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for (c, d, extent) in [
        (centre.0, direction.0, size.0),
        (centre.1, direction.1, size.1),
    ] {
        if d.abs() < 1e-12 {
            if !(0.0..=extent).contains(&c) {
                return None;
            }
            continue;
        }
        let (a, b) = ((0.0 - c) / d, (extent - c) / d);
        lo = lo.max(a.min(b));
        hi = hi.min(a.max(b));
    }
    (lo.is_finite() && hi.is_finite() && lo < hi).then_some((
        (centre.0 + lo * direction.0, centre.1 + lo * direction.1),
        (centre.0 + hi * direction.0, centre.1 + hi * direction.1),
    ))
}

/// Screen angle of a direction, degrees in `[0, 180)`.
fn line_angle(d: (f64, f64)) -> f64 {
    let a = d.1.atan2(d.0).to_degrees().rem_euclid(180.0);
    if 180.0 - a < 1e-9 { 0.0 } else { a }
}

/// The crosshair of an image of normal `image_normal` (rows × columns) through `point`, cut
/// by the planes `others` (their index normals), placed by `to_css` on a cell of `size` CSS
/// pixels. A plane parallel to the image, or whose line misses the cell, draws no line.
pub fn crosshair_geometry(
    point: Vec3,
    image_normal: Vec3,
    others: &[(MprPlane, Vec3)],
    to_css: impl Fn(Vec3) -> (f64, f64),
    size: (f64, f64),
) -> Option<CrosshairGeometry> {
    let centre = to_css(point);
    if !(centre.0.is_finite() && centre.1.is_finite()) {
        return None;
    }
    let reach = HANDLE_AT * size.0.hypot(size.1) / 2.0;
    let lines = others
        .iter()
        .filter_map(|&(plane, normal)| {
            let along = image_normal.cross(normal);
            let length = along.norm();
            if length.is_nan() || length <= 1e-6 {
                return None;
            }
            let end = to_css(point + along.scale(1.0 / length));
            let d = (end.0 - centre.0, end.1 - centre.1);
            let screen = d.0.hypot(d.1);
            if screen.is_nan() || screen <= 1e-9 {
                return None;
            }
            // Left to right (top to bottom when vertical): dot 0 left of the point, dot 1 right.
            let mut u = (d.0 / screen, d.1 / screen);
            if u.0 < -1e-9 || (u.0.abs() <= 1e-9 && u.1 < 0.0) {
                u = (-u.0, -u.1);
            }
            let (from, to) = clip_line(centre, u, size)?;
            // In a narrow cell, a dot stays off its edge (and off the slice bar).
            let at = |end: (f64, f64), sign: f64| {
                let room = distance(centre, end);
                let r = reach.min((room - EDGE_MARGIN_PX).max(room / 2.0));
                (centre.0 + sign * u.0 * r, centre.1 + sign * u.1 * r)
            };
            Some(CrosshairLine {
                plane,
                from,
                to,
                angle_deg: line_angle(u),
                handles: [at(from, -1.0), at(to, 1.0)],
            })
        })
        .collect();
    Some(CrosshairGeometry { centre, lines })
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// Distance from `p` to the segment `a`–`b`.
fn segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    distance(p, (a.0 + t * dx, a.1 + t * dy))
}

/// What a press at `at` grabs, within `tolerance` CSS pixels (at least the handles' own
/// targets): the centre first, then the nearest rotation dot, then the nearest line.
pub fn grip_at(geometry: &CrosshairGeometry, at: (f64, f64), tolerance: f64) -> Option<Grip> {
    let c = geometry.centre;
    let centre = CENTRE_HALF_PX.max(tolerance);
    if (at.0 - c.0).abs() <= centre && (at.1 - c.1).abs() <= centre {
        return Some(Grip::Centre);
    }
    let nearest = |items: Vec<(Grip, f64)>, within: f64| {
        items
            .into_iter()
            .filter(|(_, d)| *d <= within)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(g, _)| g)
    };
    let dots = geometry
        .lines
        .iter()
        .flat_map(|l| {
            l.handles
                .iter()
                .enumerate()
                .map(move |(k, &h)| (Grip::Rotate(l.plane, k), distance(at, h)))
        })
        .collect();
    nearest(dots, HANDLE_RADIUS_PX.max(tolerance)).or_else(|| {
        let lines = geometry
            .lines
            .iter()
            .map(|l| (Grip::Line(l.plane), segment_distance(at, l.from, l.to)))
            .collect();
        nearest(lines, tolerance)
    })
}

/// `angle` (radians) rounded to `SNAP_DEG` with Shift.
pub fn snapped(angle: f64, shift: bool) -> f64 {
    if !shift {
        return angle;
    }
    let step = SNAP_DEG.to_radians();
    (angle / step).round() * step
}

/// The rotation of a key in degrees, clockwise on an unmirrored screen: the key of
/// « Tourner les plans MPR de +5° » (`]` by default, `direction` +1) +5°, that of −5°
/// (`[`, −1) −5°; ±1° when `fine` (Shift, or `{` / `}` on keyboards where Shift changes the
/// key).
pub fn rotation_step(direction: f64, fine: bool) -> f64 {
    direction.signum()
        * if fine {
            FINE_KEY_STEP_DEG
        } else {
            KEY_STEP_DEG
        }
}

/// The plane rotation a key action is, `+1` or `−1`.
pub fn rotation_direction(action: Option<KeyAction>) -> Option<f64> {
    match action? {
        KeyAction::PlanesPlus => Some(1.0),
        KeyAction::PlanesMinus => Some(-1.0),
        _ => None,
    }
}

/// Whether a key pressed with Alt or AltGr down is taken all the same: when it is the key
/// of a plane rotation (`action`, read in the key table). AZERTY keyboards type `[` and `]`
/// with AltGr, which Chromium reports as `getModifierState("AltGraph")` (`alt_graph`) and,
/// on Windows, as Ctrl + Alt as well (its Ctrl then does not make it a Ctrl shortcut); macOS
/// types them with Option (Alt). The page leaves other keys with Alt to the browser.
pub fn rotation_typed_with_alt(action: Option<KeyAction>, alt: bool, alt_graph: bool) -> bool {
    (alt || alt_graph) && rotation_direction(action).is_some()
}

/// A handle being dragged.
#[derive(Debug, Clone, PartialEq)]
pub enum HandleDrag {
    /// The point, grabbed `grab` CSS pixels from it.
    Centre { grab: (f64, f64) },
    /// The planes turned in the view of `view` from `start`, about `centre` (CSS pixels), the
    /// press at `from`; `camera` mirrors the image or not.
    Rotate {
        view: MprPlane,
        start: MprOrientation,
        centre: (f64, f64),
        from: (f64, f64),
        camera: Camera2D,
    },
    /// A plane moved along its index `normal`, pressed at patient point `from`.
    Translate { normal: Vec3, from: Vec3 },
}

/// What a drag changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragOutcome {
    Orientation(MprOrientation),
    Point(Vec3),
}

impl HandleDrag {
    /// The drag moved to `at` (CSS pixels of `view`), the crosshair at `start_point` when it
    /// was pressed.
    pub fn moved(
        &self,
        volume: &Volume,
        start_point: Vec3,
        at: (f64, f64),
        shift: bool,
        view: &LayerView,
    ) -> DragOutcome {
        match self {
            HandleDrag::Centre { grab } => {
                DragOutcome::Point(view.css_to_world((at.0 - grab.0, at.1 - grab.1)))
            }
            HandleDrag::Rotate {
                view: plane,
                start,
                centre,
                from,
                camera,
            } => {
                let angle = snapped(rotation_from_drag(camera, *centre, *from, at), shift);
                DragOutcome::Orientation(start.rotated(volume, *plane, angle))
            }
            HandleDrag::Translate { normal, from } => {
                let moved = (view.css_to_world(at) - *from).dot(*normal);
                DragOutcome::Point(if moved.is_finite() {
                    start_point + normal.scale(moved)
                } else {
                    start_point
                })
            }
        }
    }

    /// What Escape gives back.
    pub fn restored(&self, start_point: Vec3) -> DragOutcome {
        match self {
            HandleDrag::Rotate { start, .. } => DragOutcome::Orientation(*start),
            _ => DragOutcome::Point(start_point),
        }
    }
}

/// The drag in progress, workspace-wide (one pointer drags a handle at a time).
struct ActiveDrag {
    drag: HandleDrag,
    base: String,
    volume: Arc<Volume>,
    start_point: Vec3,
    space: Option<String>,
    crosshair: RwSignal<Option<Crosshair>>,
    /// The orientation previewed last.
    previewed: Option<MprOrientation>,
    /// Where it was pressed (CSS pixels), and whether it went further than `CLICK_SLOP_PX`.
    pressed_at: (f64, f64),
    travelled: bool,
    /// Escape was pressed: the drag does nothing more until it is released.
    cancelled: bool,
}

/// The handles' state of the workspace, given to its viewports as a context: the
/// orientations and the drag in progress.
#[derive(Clone, Copy)]
pub struct MprHandles {
    orientations: MprOrientations,
    drag: StoredValue<Option<SendWrapper<ActiveDrag>>>,
}

impl MprHandles {
    pub fn new(orientations: MprOrientations) -> MprHandles {
        MprHandles {
            orientations,
            drag: StoredValue::new(None),
        }
    }

    pub fn orientations(&self) -> MprOrientations {
        self.orientations
    }

    /// Whether a handle is being dragged.
    pub fn dragging(&self) -> bool {
        self.drag
            .try_with_value(|d| d.as_ref().is_some_and(|d| !d.cancelled))
            .unwrap_or(false)
    }

    fn apply(&self, drag: &ActiveDrag, outcome: DragOutcome) {
        match outcome {
            DragOutcome::Orientation(o) => {
                self.orientations.set_preview(Some((drag.base.clone(), o)));
            }
            DragOutcome::Point(point) => {
                let unchanged = drag
                    .crosshair
                    .try_with_untracked(|c| c.as_ref().map(|c| c.point) == Some(point))
                    .unwrap_or(true);
                if !unchanged {
                    drag.crosshair.set(Some(Crosshair {
                        point,
                        space: drag.space.clone(),
                    }));
                }
            }
        }
    }

    /// Escape: the drag in progress gives back the orientation or the point of its press;
    /// whether there was one.
    pub fn cancel(&self) -> bool {
        let Some(mut drag) = self.drag.try_update_value(Option::take).flatten() else {
            return false;
        };
        if drag.cancelled {
            self.drag.set_value(Some(drag));
            return false;
        }
        match drag.drag.restored(drag.start_point) {
            DragOutcome::Orientation(_) => self.orientations.set_preview(None),
            outcome => self.apply(&drag, outcome),
        }
        drag.cancelled = true;
        self.drag.set_value(Some(drag));
        true
    }

    /// The pointer is released (`view`: the cell's layers' view): a rotation is kept (its
    /// stacks made again once); a line clicked without moving puts the point there, as the
    /// crosshair tool does away from the handles.
    pub fn release(&self, view: Option<&LayerView>) {
        let Some(drag) = self.drag.try_update_value(Option::take).flatten() else {
            return;
        };
        if drag.cancelled {
            return;
        }
        match drag.drag {
            HandleDrag::Rotate { .. } => {
                if let Some(o) = drag.previewed {
                    self.orientations.set(&drag.base, o);
                }
                self.orientations.set_preview(None);
            }
            HandleDrag::Translate { .. } if !drag.travelled => {
                if let Some(view) = view {
                    let point = view.css_to_world(drag.pressed_at);
                    self.apply(&drag, DragOutcome::Point(point));
                }
            }
            _ => {}
        }
    }
}

/// The crosshair of `view` (a cell showing `store`) through `point`, its lines those of the
/// other planes of its base under `orientation`.
pub fn geometry_of(
    store: &SeriesStore,
    view: &LayerView,
    point: Vec3,
    orientation: &MprOrientation,
) -> Option<CrosshairGeometry> {
    let (own, volume, _) = store.mpr()?;
    let image_normal = view.plane.as_ref()?.normal();
    let others: Vec<(MprPlane, Vec3)> = MprPlane::ALL
        .into_iter()
        .filter(|p| *p != own)
        .map(|p| (p, orientation.directions(&volume, p).0))
        .collect();
    let size = (view.size.0 / view.dpr, view.size.1 / view.dpr);
    crosshair_geometry(point, image_normal, &others, |w| view.to_css(w), size)
}

/// A segment on the screen, CSS pixels.
pub type Segment = ((f64, f64), (f64, f64));

/// The two thin strokes bounding a slab of `thickness` mm of the plane of index normal
/// `other` on an image of normal `image_normal` (BF-04 task 8): the plane's crosshair line
/// through `point` moved by ∓thickness / 2 along `other`, clipped to the cell of `size` CSS
/// pixels (`to_css`); a stroke that misses the cell is left out, none for a plane parallel to
/// the image or a thickness that is not finite and positive.
pub fn slab_strokes(
    point: Vec3,
    image_normal: Vec3,
    other: Vec3,
    thickness: f64,
    to_css: impl Fn(Vec3) -> (f64, f64),
    size: (f64, f64),
) -> Vec<Segment> {
    let along = image_normal.cross(other);
    let length = along.norm();
    if !(thickness.is_finite() && thickness > 0.0) || length.is_nan() || length <= 1e-6 {
        return Vec::new();
    }
    [-0.5, 0.5]
        .into_iter()
        .filter_map(|side| {
            let p = point + other.scale(side * thickness);
            let centre = to_css(p);
            let end = to_css(p + along.scale(1.0 / length));
            let d = (end.0 - centre.0, end.1 - centre.1);
            let screen = d.0.hypot(d.1);
            if !(centre.0.is_finite() && centre.1.is_finite()) || screen.is_nan() || screen <= 1e-9
            {
                return None;
            }
            // Left to right (top to bottom when vertical), as the line.
            let mut u = (d.0 / screen, d.1 / screen);
            if u.0 < -1e-9 || (u.0.abs() <= 1e-9 && u.1 < 0.0) {
                u = (-u.0, -u.1);
            }
            clip_line(centre, u, size)
        })
        .collect()
}

/// The slab strokes of the crosshair of `view` (a cell showing `store`) through `point`: for
/// each other plane of its base under `orientation` whose cell shows a slab (`thickness`, by
/// store UID), its plane and its strokes (`slab_strokes`).
pub fn slab_strokes_of(
    store: &SeriesStore,
    view: &LayerView,
    point: Vec3,
    orientation: &MprOrientation,
    thickness: impl Fn(&str) -> Option<f64>,
) -> Vec<(MprPlane, Vec<Segment>)> {
    let Some((own, volume, _)) = store.mpr() else {
        return Vec::new();
    };
    let Some(image_normal) = view.plane.as_ref().map(ImagePlane::normal) else {
        return Vec::new();
    };
    let base = store.source_store().series_uid().to_owned();
    let size = (view.size.0 / view.dpr, view.size.1 / view.dpr);
    MprPlane::ALL
        .into_iter()
        .filter(|p| *p != own)
        .filter_map(|p| {
            let t = thickness(&format!("mpr:{p:?}:{base}"))?;
            let other = orientation.directions(&volume, p).0;
            let centre = slab_centre(&volume, orientation, p, point);
            let strokes = slab_strokes(centre, image_normal, other, t, |w| view.to_css(w), size);
            (!strokes.is_empty()).then_some((p, strokes))
        })
        .collect()
}

/// A point of the central plane of the slab plane `plane` of `volume` shows under
/// `orientation`: `point` (the crosshair) moved along its normal onto the image the crosshair
/// selects there (`mpr::index_of`, rounded), which its cell shows (the crosshair effects put
/// it there, a scroll moves the point onto it, a preview takes it too); `point` itself beyond
/// its images.
pub fn slab_centre(
    volume: &Volume,
    orientation: &MprOrientation,
    plane: MprPlane,
    point: Vec3,
) -> Vec3 {
    let grid = plane_grid(volume, orientation, plane, GridScale::Full);
    index_of(volume, &grid, point).map_or(point, |i| move_to_index(volume, &grid, point, i))
}

/// The orientation the planes of `store`'s base show (tracked): the previewed or kept one of
/// the workspace, else the store's own.
fn shown_orientation(handles: Option<MprHandles>, store: &SeriesStore) -> MprOrientation {
    match handles {
        Some(h) => h.orientations.shown(store.source_store().series_uid()),
        None => store.mpr_orientation().unwrap_or_default(),
    }
}

/// The crosshair handles of one viewport: its press, drag and release go through `press`,
/// `drag` and `release` from the viewport's pointer and touch handlers.
#[derive(Clone, Copy)]
pub struct CrosshairGrip {
    store: StoredValue<SeriesStore>,
    view: Signal<Option<LayerView>>,
    crosshair: RwSignal<Option<Crosshair>>,
    handles: Option<MprHandles>,
}

impl CrosshairGrip {
    pub fn new(
        store: SeriesStore,
        view: Signal<Option<LayerView>>,
        crosshair: RwSignal<Option<Crosshair>>,
    ) -> CrosshairGrip {
        CrosshairGrip {
            store: StoredValue::new(store),
            view,
            crosshair,
            handles: use_context::<MprHandles>(),
        }
    }

    /// A press of the crosshair tool at `at` (CSS pixels), `tolerance` the viewport's for a
    /// handle: whether it grabbed a handle or a line (else the tool moves the point there).
    pub fn press(&self, at: (f64, f64), tolerance: f64) -> bool {
        let Some(handles) = self.handles else {
            return false;
        };
        untrack(|| {
            let store = self.store.get_value();
            let (Some((plane, volume, _)), Some(view), Some(crosshair)) =
                (store.mpr(), self.view.get(), self.crosshair.get())
            else {
                return false;
            };
            let base = store.source_store().series_uid().to_owned();
            let orientation = handles.orientations.get_untracked(&base);
            let Some(geometry) = geometry_of(&store, &view, crosshair.point, &orientation) else {
                return false;
            };
            let drag = match grip_at(&geometry, at, tolerance) {
                None => return false,
                Some(Grip::Centre) => HandleDrag::Centre {
                    grab: (at.0 - geometry.centre.0, at.1 - geometry.centre.1),
                },
                Some(Grip::Rotate(..)) => HandleDrag::Rotate {
                    view: plane,
                    start: orientation,
                    centre: geometry.centre,
                    from: at,
                    camera: view.camera,
                },
                Some(Grip::Line(other)) => HandleDrag::Translate {
                    normal: orientation.directions(&volume, other).0,
                    from: view.css_to_world(at),
                },
            };
            handles.drag.set_value(Some(SendWrapper::new(ActiveDrag {
                drag,
                base,
                volume,
                start_point: crosshair.point,
                space: crosshair.space,
                crosshair: self.crosshair,
                previewed: None,
                pressed_at: at,
                travelled: false,
                cancelled: false,
            })));
            true
        })
    }

    /// The pressed tool dragged to `at`: whether a handle took it (a cancelled drag takes it
    /// until released).
    pub fn drag(&self, at: (f64, f64), shift: bool) -> bool {
        let Some(handles) = self.handles else {
            return false;
        };
        let Some(mut drag) = handles.drag.try_update_value(Option::take).flatten() else {
            return false;
        };
        drag.travelled |= distance(at, drag.pressed_at) > CLICK_SLOP_PX;
        if !drag.cancelled
            && let Some(view) = self.view.get_untracked()
        {
            let outcome = drag
                .drag
                .moved(&drag.volume, drag.start_point, at, shift, &view);
            if let DragOutcome::Orientation(o) = outcome {
                drag.previewed = Some(o);
            }
            handles.apply(&drag, outcome);
        }
        handles.drag.set_value(Some(drag));
        true
    }

    /// A double tap with a navigation tool: the cell reset as by `R` (`reset_cell`), the
    /// orientation of its MPR base too.
    pub fn reset_cell(
        &self,
        state: RwSignal<crate::components::viewport::ViewState>,
        pet: RwSignal<Option<crate::fusion::PetDisplay>>,
        dose: RwSignal<Option<crate::dose::DoseDisplay>>,
    ) {
        let base = crate::components::viewport::mpr_base_of(&self.store.get_value());
        crate::components::viewport::reset_cell(
            state,
            base.as_deref(),
            self.handles.map(|h| h.orientations),
            pet,
            dose,
        );
    }

    /// The pointer is released.
    pub fn release(&self) {
        if let Some(handles) = self.handles {
            handles.release(self.view.get_untracked().as_ref());
        }
    }
}

/// A plane rotation of `degrees` (`rotation_step`) on an active cell showing `store` with
/// camera `camera`: the planes of its base turned in its view; whether it was an MPR cell.
pub fn rotate_by(
    orientations: MprOrientations,
    store: &SeriesStore,
    camera: Option<Camera2D>,
    degrees: f64,
) -> bool {
    let Some((plane, volume, _)) = store.mpr() else {
        return false;
    };
    let mirrored = camera.is_some_and(|c| c.flip_h != c.flip_v);
    let angle = if mirrored { -degrees } else { degrees }.to_radians();
    let source = store.source_store();
    let base = source.series_uid();
    let o = orientations
        .get_untracked(base)
        .rotated(&volume, plane, angle);
    orientations.set(base, o);
    true
}

/// The camera of a previewed image: `camera` (that of the stack's image `from`) carried onto
/// it, `anchor` (the crosshair) kept in place. `view` in device pixels.
pub fn preview_camera(
    camera: &Camera2D,
    from: &ImagePlane,
    preview: &MprPreview,
    anchor: Vec3,
    view: (f64, f64),
) -> Camera2D {
    carried_camera(
        camera,
        from,
        &preview.plane,
        pixel_aspect(&preview.plane),
        anchor,
        view,
    )
}

/// The pixel aspect (row over column spacing) a camera shows `plane` with: a lattice plane
/// (a preview snapped to an axis, or within `PARALLEL_SIN` of one) keeps the volume's
/// rectangular pixels, an oblique one has square pixels.
fn pixel_aspect(plane: &ImagePlane) -> f64 {
    if plane.col_spacing > 0.0 {
        plane.row_spacing / plane.col_spacing
    } else {
        1.0
    }
}

/// The anchor of a carried camera: the crosshair, else the centre of `plane`'s image.
pub fn anchor_of(crosshair: Option<Vec3>, plane: &ImagePlane, size: (u32, u32)) -> Vec3 {
    crosshair.unwrap_or_else(|| {
        plane.pixel_to_world(
            f64::from(size.0.saturating_sub(1)) / 2.0,
            f64::from(size.1.saturating_sub(1)) / 2.0,
        )
    })
}

/// The camera of image `slice` of `stack` (a plane just turned, BF-04) carried from `camera`
/// on `from` (the image shown before): the same millimetres per pixel, the crosshair (else
/// the centre of `from`) in place. `size` in device pixels.
pub fn carried_after_turn(
    camera: Option<Camera2D>,
    from: Option<&ImagePlane>,
    stack: &ImageStack,
    slice: usize,
    crosshair: Option<Vec3>,
    size: (u32, u32),
) -> Option<Camera2D> {
    let (camera, from) = (camera?, from?);
    let to = stack.plane(slice)?;
    let aspect = pixel_aspect(&to);
    let anchor = crosshair.unwrap_or_else(|| {
        // The patient point at the centre of the view before.
        let view = (f64::from(size.0), f64::from(size.1));
        let c = camera.screen_to_image((view.0 / 2.0, view.1 / 2.0), view);
        oxideviewer_core::annotation::image_to_world(Some(from), c)
    });
    Some(carried_camera(
        &camera,
        from,
        &to,
        aspect,
        anchor,
        (f64::from(size.0), f64::from(size.1)),
    ))
}

/// `view` (the layers' view of the stack's image) for the previewed image of its store, if
/// one shows: its plane, frame and camera.
pub fn with_preview(view: LayerView, store: &SeriesStore, crosshair: Option<Vec3>) -> LayerView {
    let (Some(preview), Some(from)) = (store.mpr_preview(), view.plane) else {
        return view;
    };
    let size = view.frame.as_ref().map_or((1, 1), |f| (f.width, f.height));
    let anchor = anchor_of(crosshair, &from, size);
    LayerView {
        slice: preview.index,
        camera: preview_camera(&view.camera, &from, &preview, anchor, view.size),
        plane: Some(preview.plane),
        frame: Some(preview.frame.clone()),
        ..view
    }
}

/// Draws the previewed image of `store`, if one shows, instead of image `slice` of `stack`:
/// no segmentation, fusion nor slab (a preview). Whether it drew (or failed: `error`).
#[allow(clippy::too_many_arguments)]
pub fn draw_preview(
    store: &SeriesStore,
    renderer: &std::cell::RefCell<Option<GlRenderer>>,
    canvas: &web_sys::HtmlCanvasElement,
    stack: &ImageStack,
    slice: usize,
    state: &ViewState,
    crosshair: Option<Vec3>,
    size: (u32, u32),
) -> Option<Result<(), String>> {
    let preview = store.mpr_preview()?;
    let (Some(camera), Some(voi), Some(from)) = (state.camera, state.voi, stack.plane(slice))
    else {
        return Some(Ok(()));
    };
    if size.0 == 0 {
        return Some(Ok(()));
    }
    let meta = stack.meta(slice);
    let shown = meta
        .pixel
        .as_ref()
        .map_or((1, 1), |p| (u32::from(p.columns), u32::from(p.rows)));
    let view = (f64::from(size.0), f64::from(size.1));
    let camera = preview_camera(
        &camera,
        &from,
        &preview,
        anchor_of(crosshair, &from, shown),
        view,
    );
    let monochrome1 = meta
        .pixel
        .as_ref()
        .is_some_and(|p| p.photometric == Photometric::Monochrome1);
    let inverted = display_inverted(None, monochrome1, state.invert);
    let mut slot = renderer.borrow_mut();
    if slot.is_none() {
        match GlRenderer::new(canvas) {
            Ok(r) => *slot = Some(r),
            Err(e) => return Some(Err(e)),
        }
    }
    let gl = slot.as_mut()?;
    gl.resize(size.0, size.1);
    let key = FrameKey::with_variant(
        store.series_uid(),
        preview.index,
        FrameKey::variant(preview.generation, None),
    );
    Some(gl.draw(
        &key,
        &preview.frame,
        &camera,
        view,
        &voi,
        &state.color,
        inverted,
        &[],
        None,
        &[],
    ))
}

/// The tooltip of a grip.
fn grip_title(grip: Grip) -> &'static str {
    match grip {
        Grip::Centre => tr("Déplacer le point du réticule"),
        Grip::Rotate(..) => tr("Tourner les plans (Maj : par pas de 15°)"),
        Grip::Line(_) => tr("Déplacer ce plan"),
    }
}

/// The cursor over a grip.
fn grip_cursor(grip: Grip) -> &'static str {
    match grip {
        Grip::Centre => "move",
        Grip::Rotate(..) => "grab",
        Grip::Line(_) => "pointer",
    }
}

/// An attribute number to 10⁻² (never « -0.00 »).
fn number(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    format!("{:.2}", r + 0.0)
}

/// The crosshair of an MPR cell: its lines, and its handles with the crosshair tool. Sets
/// `data-plane` and `data-mpr-preview` on `viewport`, and the tooltip and cursor of the
/// handle under `hover` on `canvas`.
#[component]
pub fn CrosshairLayer(
    store: SeriesStore,
    view: Signal<Option<LayerView>>,
    crosshair: RwSignal<Option<Crosshair>>,
    tool: Signal<Tool>,
    viewport: NodeRef<html::Div>,
    canvas: NodeRef<html::Canvas>,
    hover: Signal<Option<(f64, f64)>>,
) -> impl IntoView {
    let handles = use_context::<MprHandles>();
    let own = store.mpr().map(|(p, _, _)| p);
    let geometry = {
        let store = store.clone();
        Memo::new(move |_| -> Option<CrosshairGeometry> {
            own?;
            // Never a crosshair set in another frame of reference (BF-06).
            let point = crosshair.get().filter(|c| c.reaches(&store))?.point;
            let view = view.get()?;
            let orientation = shown_orientation(handles, &store);
            geometry_of(&store, &view, point, &orientation)
        })
    };
    // The slabs of the other planes: two thin strokes about each one's line (BF-04 task 8).
    let slabs = use_context::<MprSlabs>();
    let strokes = {
        let store = store.clone();
        Memo::new(move |_| -> Vec<(MprPlane, Vec<Segment>)> {
            let Some(slabs) = slabs else {
                return Vec::new();
            };
            let (Some(point), Some(view)) = (
                crosshair
                    .get()
                    .filter(|c| c.reaches(&store))
                    .map(|c| c.point),
                view.get(),
            ) else {
                return Vec::new();
            };
            let orientation = shown_orientation(handles, &store);
            slab_strokes_of(&store, &view, point, &orientation, |uid| {
                slabs.thickness(uid)
            })
        })
    };
    let active = Memo::new(move |_| tool.get() == Tool::Crosshair);
    // Attributes of the viewport: its plane (the border's colour) and the preview.
    {
        let store = store.clone();
        Effect::new(move |_| {
            let Some(node) = viewport.get() else {
                return;
            };
            match own {
                Some(p) => {
                    let _ = node.set_attribute("data-plane", plane_key(p));
                }
                None => {
                    let _ = node.remove_attribute("data-plane");
                }
            }
            if store.mpr_previewing() {
                let _ = node.set_attribute("data-mpr-preview", "true");
            } else {
                let _ = node.remove_attribute("data-mpr-preview");
            }
        });
    }
    // Tooltip and cursor of the handle under the pointer.
    Effect::new(move |_| {
        let Some(node) = canvas.get() else {
            return;
        };
        let grip = active
            .get()
            .then(|| {
                let at = hover.get()?;
                geometry.with(|g| grip_at(g.as_ref()?, at, 0.0))
            })
            .flatten();
        let style = web_sys::HtmlElement::style(&node);
        match grip {
            Some(g) => {
                let _ = node.set_attribute("title", grip_title(g));
                let _ = style.set_property("cursor", grip_cursor(g));
            }
            None => {
                let _ = node.remove_attribute("title");
                let _ = style.remove_property("cursor");
            }
        }
    });
    move || {
        let g = geometry.get()?;
        let lines = g
            .lines
            .iter()
            .map(|l| {
                let key = plane_key(l.plane);
                view! {
                    <line
                        class=format!("crosshair-line {key}")
                        data-testid=format!("crosshair-line-{key}")
                        data-angle=number(l.angle_deg)
                        x1=number(l.from.0)
                        y1=number(l.from.1)
                        x2=number(l.to.0)
                        y2=number(l.to.1)
                    />
                }
            })
            .collect_view();
        // After the two lines (the specs read `line` 0 and 1): paths.
        let slab_strokes = strokes
            .get()
            .into_iter()
            .flat_map(|(plane, strokes)| {
                let key = plane_key(plane);
                strokes.into_iter().enumerate().map(move |(k, (a, b))| {
                    view! {
                        <path
                            class=format!("crosshair-slab {key}")
                            data-testid=format!("crosshair-slab-{key}-{k}")
                            d=format!(
                                "M{} {}L{} {}",
                                number(a.0),
                                number(a.1),
                                number(b.0),
                                number(b.1),
                            )
                        />
                    }
                })
            })
            .collect_view();
        let handles = active.get().then(|| {
            let dots = g
                .lines
                .iter()
                .flat_map(|l| {
                    let key = plane_key(l.plane);
                    l.handles.iter().enumerate().map(move |(k, h)| {
                        view! {
                            <circle
                                class=format!("crosshair-rotate {key}")
                                data-testid=format!("crosshair-rotate-{key}-{k}")
                                cx=number(h.0)
                                cy=number(h.1)
                                r="4.5"
                            />
                        }
                    })
                })
                .collect_view();
            let (x, y) = g.centre;
            view! {
                {dots}
                <rect
                    class="crosshair-centre"
                    data-testid="crosshair-centre"
                    x=number(x - 4.0)
                    y=number(y - 4.0)
                    width="8"
                    height="8"
                />
            }
        });
        Some(view! {
            <svg class="crosshair-layer" data-testid="crosshair" xmlns="http://www.w3.org/2000/svg">
                {lines}
                {slab_strokes}
                {handles}
            </svg>
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: Vec3 = Vec3::new(1.0, 0.0, 0.0);
    const Y: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    const Z: Vec3 = Vec3::new(0.0, 0.0, 1.0);

    /// An axial image of 1 mm pixels shown at 2 CSS pixels per mm, (0, 0, z) at (200, 150).
    fn axial_css(w: Vec3) -> (f64, f64) {
        (200.0 + 2.0 * w.x, 150.0 + 2.0 * w.y)
    }

    fn geometry(others: &[(MprPlane, Vec3)]) -> CrosshairGeometry {
        crosshair_geometry(
            Vec3::new(0.0, 0.0, 64.0),
            Z,
            others,
            axial_css,
            (400.0, 300.0),
        )
        .unwrap()
    }

    #[test]
    fn a_slab_has_two_strokes_parallel_to_its_line() {
        let point = Vec3::new(0.0, 0.0, 64.0);
        // A 20 mm coronal slab on the axial image: rows y = ∓10 mm, 40 CSS px apart.
        let strokes = slab_strokes(point, Z, Y, 20.0, axial_css, (400.0, 300.0));
        assert_eq!(
            strokes,
            vec![
                ((0.0, 130.0), (400.0, 130.0)),
                ((0.0, 170.0), (400.0, 170.0))
            ]
        );
        // A turned plane: the strokes stay parallel to its line, 40 px from it.
        let n = Vec3::new(-(0.5f64.sin()), 0.5f64.cos(), 0.0);
        let strokes = slab_strokes(point, Z, n, 20.0, axial_css, (400.0, 300.0));
        assert_eq!(strokes.len(), 2);
        let line = geometry(&[(MprPlane::Coronal, n)]).lines[0].clone();
        let direction = |(a, b): ((f64, f64), (f64, f64))| (b.1 - a.1).atan2(b.0 - a.0);
        for (k, s) in strokes.iter().enumerate() {
            assert!((direction(*s) - direction((line.from, line.to))).abs() < 1e-9);
            // Distance of the stroke from the point (200, 150), along the image's normal side.
            let (a, b) = *s;
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let d = ((200.0 - a.0) * dy - (150.0 - a.1) * dx) / dx.hypot(dy);
            assert!((d.abs() - 20.0).abs() < 1e-9, "stroke {k}: {d}");
        }
        // Parallel to the image, no thickness, a stroke off the cell: nothing, or one.
        assert!(slab_strokes(point, Z, Z, 20.0, axial_css, (400.0, 300.0)).is_empty());
        assert!(slab_strokes(point, Z, Y, 0.0, axial_css, (400.0, 300.0)).is_empty());
        assert!(slab_strokes(point, Z, Y, f64::NAN, axial_css, (400.0, 300.0)).is_empty());
        assert_eq!(
            slab_strokes(point, Z, Y, 200.0, axial_css, (400.0, 300.0)),
            Vec::<((f64, f64), (f64, f64))>::new()
        );
        let near_edge = Vec3::new(0.0, 70.0, 64.0);
        assert_eq!(
            slab_strokes(near_edge, Z, Y, 20.0, axial_css, (400.0, 300.0)),
            vec![((0.0, 270.0), (400.0, 270.0))]
        );
    }

    #[test]
    fn lines_are_the_other_planes_clipped_to_the_cell() {
        let g = geometry(&[(MprPlane::Coronal, Y), (MprPlane::Sagittal, X)]);
        assert_eq!(g.centre, (200.0, 150.0));
        let [coronal, sagittal] = &g.lines[..] else {
            panic!("two lines");
        };
        // The coronal plane cuts the axial image along its rows, the sagittal along its columns.
        assert_eq!(coronal.plane, MprPlane::Coronal);
        assert_eq!(coronal.angle_deg, 0.0);
        let xs = [
            coronal.from.0.min(coronal.to.0),
            coronal.from.0.max(coronal.to.0),
        ];
        assert_eq!(xs, [0.0, 400.0]);
        assert_eq!((coronal.from.1, coronal.to.1), (150.0, 150.0));
        assert_eq!(sagittal.angle_deg, 90.0);
        assert_eq!((sagittal.from.0, sagittal.to.0), (200.0, 200.0));
        // The dots at 35 % of the half-diagonal (250 px) from the point.
        for h in coronal.handles.iter().chain(&sagittal.handles) {
            assert!((distance(*h, g.centre) - 87.5).abs() < 1e-9);
        }
        // A plane turned by 30° about the axial normal: its line turns by 30° on the screen.
        let n = Vec3::new(-(30f64.to_radians().sin()), 30f64.to_radians().cos(), 0.0);
        let turned = geometry(&[(MprPlane::Coronal, n)]);
        assert!((turned.lines[0].angle_deg - 30.0).abs() < 1e-9);
        // A narrow cell: the dots of a horizontal line stay off its edges.
        let narrow = crosshair_geometry(
            Vec3::new(0.0, 0.0, 64.0),
            Z,
            &[(MprPlane::Coronal, Y)],
            |w| (150.0 + 2.0 * w.x, 400.0 + 2.0 * w.y),
            (300.0, 800.0),
        )
        .unwrap();
        assert_eq!(narrow.lines[0].handles, [(32.0, 400.0), (268.0, 400.0)]);
        // A plane parallel to the image draws nothing; a point off the cell neither.
        assert!(geometry(&[(MprPlane::Axial, Z)]).lines.is_empty());
        let off = crosshair_geometry(
            Vec3::new(300.0, 0.0, 64.0),
            Z,
            &[(MprPlane::Sagittal, X)],
            axial_css,
            (400.0, 300.0),
        )
        .unwrap();
        assert!(off.lines.is_empty());
    }

    #[test]
    fn clipping_keeps_the_part_inside() {
        let (a, b) = clip_line((10.0, 10.0), (1.0, 1.0), (100.0, 50.0)).unwrap();
        assert_eq!((a, b), ((0.0, 0.0), (50.0, 50.0)));
        assert!(clip_line((10.0, 60.0), (1.0, 0.0), (100.0, 50.0)).is_none());
        assert!(clip_line((10.0, 10.0), (0.0, 0.0), (100.0, 50.0)).is_none());
        assert!(clip_line((f64::NAN, 10.0), (1.0, 0.0), (100.0, 50.0)).is_none());
    }

    #[test]
    fn handles_are_hit_centre_first_then_dots_then_lines() {
        let g = geometry(&[(MprPlane::Coronal, Y), (MprPlane::Sagittal, X)]);
        assert_eq!(grip_at(&g, (203.0, 147.0), 0.0), Some(Grip::Centre));
        // The dots: 87.5 px from the point, within 6 px (a 12 px target).
        assert_eq!(
            grip_at(&g, (200.0 + 87.5 + 5.0, 150.0), 0.0),
            Some(Grip::Rotate(MprPlane::Coronal, 1))
        );
        assert_eq!(
            grip_at(&g, (200.0, 150.0 - 87.5 + 4.0), 0.0),
            Some(Grip::Rotate(MprPlane::Sagittal, 0))
        );
        // Along a line, away from its dots: the line, within the viewport's tolerance.
        assert_eq!(
            grip_at(&g, (330.0, 154.0), 6.0),
            Some(Grip::Line(MprPlane::Coronal))
        );
        assert_eq!(grip_at(&g, (330.0, 164.0), 6.0), None);
        assert_eq!(
            grip_at(&g, (330.0, 164.0), 18.0),
            Some(Grip::Line(MprPlane::Coronal))
        );
        // Nothing near: the tool moves the point.
        assert_eq!(grip_at(&g, (50.0, 40.0), 6.0), None);
    }

    #[test]
    fn shift_snaps_the_angle_to_15_degrees() {
        let deg = |a: f64| a.to_degrees();
        assert!((deg(snapped(22.0f64.to_radians(), true)) - 15.0).abs() < 1e-9);
        assert!((deg(snapped(23.0f64.to_radians(), true)) - 30.0).abs() < 1e-9);
        assert!((deg(snapped(-8.0f64.to_radians(), true)) + 15.0).abs() < 1e-9);
        assert_eq!(snapped(0.3, false), 0.3);
    }

    #[test]
    fn alt_only_for_rotation() {
        use crate::keymap::{KeyContext, Keymap};
        let km = Keymap::default();
        let action = |key: &str| km.action(KeyContext::Image, key);
        // AZERTY on Linux (AltGraph), on Windows (AltGraph, Ctrl + Alt), Option on macOS.
        for (alt, alt_graph) in [(false, true), (true, true), (true, false)] {
            for key in ["[", "]", "{", "}"] {
                assert!(
                    rotation_typed_with_alt(action(key), alt, alt_graph),
                    "{key}"
                );
            }
            // Other keys with Alt stay the browser's.
            assert!(!rotation_typed_with_alt(action("r"), alt, alt_graph));
            assert!(!rotation_typed_with_alt(action("("), alt, alt_graph));
        }
        // Without Alt nor AltGr: the page's usual path (Ctrl alone: its shortcuts).
        assert!(!rotation_typed_with_alt(action("["), false, false));
        // A rotation moved to another key: that key with Alt turns, `[` no longer does.
        let mut km = Keymap::default();
        km.assign(KeyAction::PlanesMinus, "q", false).unwrap();
        assert!(rotation_typed_with_alt(
            km.action(KeyContext::Image, "q"),
            true,
            false
        ));
        assert!(!rotation_typed_with_alt(
            km.action(KeyContext::Image, "["),
            true,
            false
        ));
    }

    #[test]
    fn brackets_turn_by_5_and_1_degrees() {
        assert_eq!(rotation_step(1.0, false), 5.0);
        assert_eq!(rotation_step(-1.0, false), -5.0);
        assert_eq!(rotation_step(1.0, true), 1.0);
        assert_eq!(rotation_step(-1.0, true), -1.0);
        assert_eq!(rotation_direction(Some(KeyAction::PlanesPlus)), Some(1.0));
        assert_eq!(rotation_direction(Some(KeyAction::Reset)), None);
    }

    /// An axial volume of 32 × 32 × 16 voxels of 1 × 1 × 2 mm.
    fn phantom() -> Volume {
        let stack = crate::data::test_axial_stack(32, 16);
        let frames = vec![vec![0.0f32; 32 * 32]; 16];
        let views: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        Volume::from_stack(&stack, &views, usize::MAX).unwrap()
    }

    /// The layers' view of the axial image through z = 64 of the phantom, 2 device pixels
    /// per mm at a device pixel ratio of 1.
    fn axial_view() -> LayerView {
        LayerView {
            series_uid: "mpr:Axial:2".into(),
            slice: 32,
            base_series_uid: "2".into(),
            half_step: 1.0,
            camera: Camera2D::fit((256, 256), (512.0, 512.0), 1.0),
            size: (512.0, 512.0),
            dpr: 1.0,
            plane: Some(ImagePlane {
                position: Vec3::new(-128.0, -128.0, 64.0),
                row_cosines: X,
                col_cosines: Y,
                row_spacing: 1.0,
                col_spacing: 1.0,
                slice_thickness: Some(2.0),
            }),
            frame: None,
            unit: "HU",
            central_plane: false,
        }
    }

    #[test]
    fn a_rotation_drag_turns_the_other_planes_and_escape_gives_them_back() {
        let volume = phantom();
        let view = axial_view();
        let point = Vec3::new(0.0, 0.0, 64.0);
        let centre = view.to_css(point);
        let start = MprOrientation::IDENTITY;
        let drag = HandleDrag::Rotate {
            view: MprPlane::Axial,
            start,
            centre,
            from: (centre.0 + 100.0, centre.1),
            camera: view.camera,
        };
        // Dragged 32° clockwise: 32°, or 30° with Shift.
        let to = |deg: f64| {
            let a = deg.to_radians();
            (centre.0 + 100.0 * a.cos(), centre.1 + 100.0 * a.sin())
        };
        for (shift, expected) in [(false, 32.0), (true, 30.0)] {
            let DragOutcome::Orientation(o) = drag.moved(&volume, point, to(32.0), shift, &view)
            else {
                panic!("a rotation");
            };
            let wanted = start.rotated(&volume, MprPlane::Axial, f64::to_radians(expected));
            assert!(
                (o.angle_from_identity_deg(&volume, MprPlane::Coronal) - expected).abs() < 1e-9
            );
            for axis in [X, Y, Z] {
                assert!((o.apply(axis) - wanted.apply(axis)).norm() < 1e-12);
            }
            // Its coronal line turned as far on the screen, following the pointer.
            let g = crosshair_geometry(
                point,
                Z,
                &[(
                    MprPlane::Coronal,
                    o.directions(&volume, MprPlane::Coronal).0,
                )],
                |w| view.to_css(w),
                (512.0, 512.0),
            )
            .unwrap();
            assert!((g.lines[0].angle_deg - expected).abs() < 1e-9);
        }
        assert_eq!(drag.restored(point), DragOutcome::Orientation(start));
    }

    #[test]
    fn slab_strokes_are_centred_on_the_image_the_other_plane_shows() {
        use oxideviewer_core::mpr::plane_geometry;
        let volume = phantom();
        // Coronal images 1 mm apart at y = −16 … 15: the crosshair at y = 0.4 shows y = 0.
        let point = Vec3::new(3.0, 0.4, 64.0);
        let centre = slab_centre(&volume, &MprOrientation::IDENTITY, MprPlane::Coronal, point);
        assert!(
            (centre - Vec3::new(3.0, 0.0, 64.0)).norm() < 1e-9,
            "{centre:?}"
        );
        // A turned plane: on its image, along its normal.
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.5);
        let grid = plane_grid(&volume, &turned, MprPlane::Coronal, GridScale::Full);
        let index = index_of(&volume, &grid, point).unwrap();
        let centre = slab_centre(&volume, &turned, MprPlane::Coronal, point);
        let on = plane_geometry(&volume, &grid, index, None);
        assert!((centre - on.position).dot(on.normal()).abs() < 1e-9);
        assert!((centre - point).cross(on.normal()).norm() < 1e-9);
        // Beyond its images: the point itself.
        let far = Vec3::new(3.0, 400.0, 64.0);
        assert_eq!(
            slab_centre(&volume, &MprOrientation::IDENTITY, MprPlane::Coronal, far),
            far
        );
    }

    #[test]
    fn a_preview_keeps_the_pixel_aspect_of_its_plane() {
        // A lattice preview (a plane snapped to 90°, shown at full scale): a coronal image of
        // 0.7 mm columns and 2.5 mm rows is not squashed into square pixels.
        let view = axial_view();
        let from = view.plane.unwrap();
        let preview = crate::data::MprPreview {
            index: 3,
            plane: ImagePlane {
                position: Vec3::new(-128.0, 0.0, 0.0),
                row_cosines: X,
                col_cosines: Z,
                row_spacing: 2.5,
                col_spacing: 0.7,
                slice_thickness: Some(0.7),
            },
            frame: std::sync::Arc::new(crate::data::DecodedFrame {
                width: 4,
                height: 4,
                values: vec![0.0; 16],
                rgba: None,
                indices: None,
                min: 0.0,
                max: 0.0,
            }),
            generation: 1,
        };
        let camera = preview_camera(
            &view.camera,
            &from,
            &preview,
            Vec3::new(0.0, 0.0, 64.0),
            view.size,
        );
        assert!((camera.pixel_aspect - 2.5 / 0.7).abs() < 1e-12);
    }

    #[test]
    fn a_line_drag_moves_its_plane_along_its_normal() {
        let volume = phantom();
        let view = axial_view();
        let point = Vec3::new(0.0, 0.0, 64.0);
        let from = view.css_to_world((400.0, 258.0));
        let drag = HandleDrag::Translate { normal: Y, from };
        // 20 CSS pixels down and 30 along: the coronal plane 10 mm further, the point with it.
        let DragOutcome::Point(p) = drag.moved(&volume, point, (430.0, 278.0), false, &view) else {
            panic!("a point");
        };
        assert!((p - Vec3::new(0.0, 10.0, 64.0)).norm() < 1e-9);
        assert_eq!(drag.restored(point), DragOutcome::Point(point));
        // The centre keeps where it was grabbed.
        let centre = HandleDrag::Centre { grab: (3.0, -2.0) };
        let DragOutcome::Point(p) = centre.moved(&volume, point, (280.0, 255.0), false, &view)
        else {
            panic!("a point");
        };
        assert!((p - Vec3::new(10.0, 0.0, 64.0)).norm() < 1e-9);
    }
}
