//! The 3D cell: the volume of a CT series (`vrt::VrtVolumes`) ray cast by
//! the GPU (`render::volume::VolumeRenderer`, its own canvas and context)
//! through the orbit camera of the cell's `VrtState`, kept by the workspace
//! so that view and settings survive layouts.
//!
//! The renderer is created when the canvas mounts (it reads the GPU's
//! `MAX_3D_TEXTURE_SIZE`, which the workspace waits for before building the
//! volume, `limits_read`); the texture is uploaded one slab per animation
//! frame once the volume is built; images are drawn at most once per
//! animation frame, from an effect on a `Memo` of what the drawing uses
//! (state, size, interaction, uploaded volume, PET drawn, surfaces drawn):
//! the drawing writes the state only to give it its first camera or to fit a
//! new canvas size, both of which settle at once. During a drag, a wheel
//! turn, a view button or a key that turns the view (`turns`), and 150 ms
//! after, images are cast at half resolution with longer steps
//! (`VrtState::params`). Double-click: the oracle picks the patient point
//! under the pointer (`core::vrt::pick_scene` with the PET and the surfaces
//! of the last full image, one ray on the CPU), names the object it lies on
//! (« Pointé : GTV », `vrt-picked`) and gives both to the workspace
//! (`on_pick`: the crosshair, a structure selected), whose crosshair the
//! cell marks (a `Memo` of the projected point, reactive SVG attributes).
//!
//! The surfaces of the CT (`surfaces`: the masks of `vrt_surfaces::SurfaceStore`
//! and the candidates of the tabs) are uploaded after the CT and the PET:
//! the masks of a new build with `set_masks` (every slice), a newer version
//! of the same build with `update_masks` of the slices changed since the
//! version given (`SurfaceSceneState::changes_since`, every slice when the
//! changes kept do not go back that far), no masks with `clear_masks`; the
//! drawing adds the objects of `surface_objects` (eyes, colours, opacity:
//! uniforms only) once their masks are complete on the GPU, and
//! `data-vrt-ready` waits for the masks of the current version. The points
//! and open contours of the structure sets drawn on the CT are marks above
//! the image (`components::vrt_marks::VrtMarks`, its own SVG layer), and
//! so are the beams of the plans of its frame of reference (`plan`, the
//! workspace's `PlanScene3d`): neither the crop nor `F` touches them, and
//! they never change the image. A beam's-eye view (`VrtState::bev`, its
//! target `PlanScene3d::bev`) looks from the beam's source in perspective:
//! the drawing gives the state `bev_camera` until its camera `is_bev_of` the
//! target (another point or beam: its camera, the framing kept), fitted to
//! the field (`refit_bev`); a left drag pans; the view buttons leave it first
//! (`VrtState::show_view`); its banner (`vrt-bev-banner`, above the top
//! letter in the column `vrt-top`, compact in a narrow cell) says what it
//! looks from, « Quitter » leaves it; `VrtMarks` draws its field (`vrt-bev`).
//!
//! The functional overlay of the cell (`vrt::Functional3d`, one per 3D cell):
//! its fused PET (`pet`, a `PetDisplay` in `PetMode::Fusion` whose volume the
//! workspace builds for the 2D fusion as well, `pet_volume`), else its dose
//! (`dose`, a `DoseDisplay` in `DoseMode::Fusion`, its volume and reference
//! those of the 2D, `dose_overlay`), is uploaded after the CT, as a second
//! texture (`begin_overlay_upload` of the very volume of the 2D, reduced by
//! `overlay_3d_reduction`, divided by its `texture_scale()`), freed when it
//! goes; the drawing adds it (`Functional3d::params`: the PET in « MIP » by
//! default, the dose as isosurfaces of its isodose levels or, in wash, as a
//! MIP), the PET's or the wash's colour scale, or the isodose legend, borders
//! the cell, Shift + right drag (or Ctrl + Shift + left drag) sets the PET's
//! or the wash's window (`DragKind::OverlayWindow`), as Shift + W/L in 2D.
//!
//! With `?debug=1`, `window.oxideviewerVrtOracle(cell, x, y)` gives the RGBA
//! of the CPU oracle (`raycast_pixel_scene`, with the PET or the dose and the
//! surfaces of that image) at device pixel `(x, y)` of the last full-quality
//! image of 3D cell `cell` (same camera, parameters and size),
//! `window.oxideviewerVrtOracleAs(cell, width, height, jitter, x, y)` that
//! scene cast on a canvas of another size framed alike, jitter on or off (the
//! conditions of a printed table), `window.oxideviewerVrtPick(cell,
//! x, y)` the point it picks at the continuous device position `(x, y)`
//! (`pick_scene`, `[x, y, z]` or `null`) and `window.oxideviewerVrtPickScene(cell,
//! x, y)` that pick with what it lies on (`{point, hit, key, name}`, `hit`
//! being `ct`, `overlay` or `surface`): the e2e compare the GPU's pixels with
//! them. `window.oxideviewerVrtDebugScene(cell, spec)` (also `?debug=1`
//! only) gives 3D cell `cell` test surfaces — spheres of coverage on mask
//! grids of its volume, uploaded in place of the CT's surfaces
//! (`VolumeRenderer::set_masks`) and drawn with their uniforms
//! (`surface_uniforms`) —, turns its PET into « Isosurfaces » of given
//! levels and may give it a camera drawn instead of its own (with an eye: a
//! perspective one); the oracle hooks then cast the same scene with that
//! camera (`raycast_pixel_scene`, `pick_scene`), and `data-vrt-debug-scene`
//! says when its full image is shown: the shader's « ter » blocks and its
//! perspective ray (step 1 quater) checked against the oracle.
//! `data-vrt-surfaces-update-ms` is the time from the end of the last stroke
//! on the CT (`SegmentationState::settled`) to the upload of the last mask
//! slice it changed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::rtdose::DoseUnits;
use oxideviewer_core::volume::Volume;
use oxideviewer_core::vrt::mask::{IndexBox, MASK_CHANNELS, MaskGrid, NativeGrid};
use oxideviewer_core::vrt::{
    Camera3D, DEFAULT_SURFACE_OPACITY, Hit, IsoLevel, MaskVolume, Modality3d, Mode, Overlay,
    OverlayParams, OverlayRender, Preset, RenderParams, Scene, ScenePick, SurfaceObject, Surfaces,
    View, orientation_labels, pick_scene, raycast_pixel_scene,
};
use send_wrapper::SendWrapper;
use serde::Deserialize;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{PointerEvent, ResizeObserver, WheelEvent};

use crate::components::color_scale::ColorScale;
use crate::components::dose_menu::DoseControls;
use crate::components::isodose_legend::{IsodoseLegend, LegendRow};
use crate::components::pet_menu::PetControls;
use crate::components::viewport::{
    Crosshair, ViewState, device_pixel_ratio, now_ms, pointer_offset,
};
use crate::components::vrt_marks::{MarksDrawn, VrtMarks, cross_arms};
use crate::data::SeriesStore;
use crate::dose::{
    DoseDisplay, DoseMode, DoseOverlay, DoseStyle, DoseUnitChoice, DoseVolume, DoseVolumeState,
    display_level_label, dose_attr, line_color, source_text, unit_label, wash_window_after_drag,
};
use crate::fusion::{
    PetDisplay, PetMode, PetVolume, PetVolumeState, fusion_window, scale_attr, window_after_drag,
};
use crate::i18n::{tr, trf};
use crate::keymap::{KeyAction, hinted};
use crate::overlay_volumes::OverlayVolumeState;
use crate::plans::{PlanScene3d, bev_banner, bev_help};
use crate::render::volume::{UploadProgress, VolumeRenderer, mask_from_texels, surface_uniforms};
use crate::rtstruct::StructureSet;
use crate::touch::{Gesture, TouchConfig, TouchTracker};
use crate::vrt::{
    Functional3d, OverlayNote, VrtState, VrtVolume, bev_camera, dose_loading, dose_reduced_text,
    dose_render_key, is_bev_of, isosurface_levels, isosurfaces_dropped, levels_dropped_text,
    marks_crosshair, menu_presets, modality_key, mode_key, overlay_3d_reduction, pet_loading,
    pet_reduced_text, pet_threshold, preset_label, reduced_text, refit, refit_bev, render_key,
    volume_refusal,
};
use crate::vrt_surfaces::{
    SurfaceKey, SurfaceSceneState, dropped_text, hit_attr, hit_key, key_names, object_keys,
    reduced_surfaces_text, surface_objects,
};

/// How long an interaction keeps the fast rendering after its last move.
const SETTLE_MS: u64 = 150;
/// Zoom of a wheel turn of 100 (one notch).
const WHEEL_ZOOM: f64 = 1.1;
/// Below this width (CSS px), a cell's beam's-eye view banner is compact
/// (`narrow`: the title alone, smaller): a cell of a 2 × 2 layout.
const NARROW_CELL_CSS_PX: f64 = 480.0;

/// The standard views of the cell's buttons: test id suffix and letter.
const VIEWS: [(View, &str, &str); 6] = [
    (View::Anterior, "a", "A"),
    (View::Posterior, "p", "P"),
    (View::Right, "r", "R"),
    (View::Left, "l", "L"),
    (View::Head, "h", "H"),
    (View::Feet, "f", "F"),
];

fn view_title(view: View) -> &'static str {
    match view {
        View::Anterior => tr("Vue antérieure"),
        View::Posterior => tr("Vue postérieure"),
        View::Right => tr("Vue droite"),
        View::Left => tr("Vue gauche"),
        View::Head => tr("Vue de la tête"),
        View::Feet => tr("Vue des pieds"),
    }
}

/// CSS background of a preset's colour swatch: the colours of its opaque
/// points, a grey ramp for the projections.
fn swatch(preset: &Preset) -> String {
    match preset.mode {
        Mode::Mip | Mode::Drr => "linear-gradient(90deg, #000, #fff)".to_owned(),
        Mode::MinIp => "linear-gradient(90deg, #fff, #000)".to_owned(),
        Mode::Composite => {
            let stops: Vec<String> = preset
                .tf
                .points
                .iter()
                .filter(|p| p.opacity > 0.0)
                .map(|p| format!("rgb({}, {}, {})", p.rgb[0], p.rgb[1], p.rgb[2]))
                .collect();
            match stops.as_slice() {
                [] => "#000".to_owned(),
                [one] => one.clone(),
                _ => format!("linear-gradient(90deg, {})", stops.join(", ")),
            }
        }
    }
}

/// The volume whose texture is (being) uploaded, compared by identity.
#[derive(Clone)]
struct ReadyVolume(Arc<VrtVolume>);

impl PartialEq for ReadyVolume {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The functional overlay whose texture is (being) uploaded — the cell's
/// fused PET or its dose, the volume of `vrt::Functional3d` —, compared by
/// identity.
#[derive(Clone)]
enum ReadyOverlay {
    Pet(Arc<PetVolume>),
    Dose(Arc<DoseVolume>),
}

impl PartialEq for ReadyOverlay {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ReadyOverlay::Pet(a), ReadyOverlay::Pet(b)) => Arc::ptr_eq(a, b),
            (ReadyOverlay::Dose(a), ReadyOverlay::Dose(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl ReadyOverlay {
    /// Its volume at native resolution: that of the 2D and of the CPU
    /// oracle (the GPU's texture may be reduced, spec decision 5).
    fn volume(&self) -> &Volume {
        match self {
            ReadyOverlay::Pet(v) => &v.volume,
            ReadyOverlay::Dose(v) => &v.volume,
        }
    }

    fn is_dose(&self) -> bool {
        matches!(self, ReadyOverlay::Dose(_))
    }

    /// Starts the upload of its texture (`begin_overlay_upload` of the very
    /// volume of the 2D, divided by its `texture_scale`, reduced by
    /// `factors`).
    fn begin_upload(&self, r: &mut VolumeRenderer, factors: [u32; 3]) -> Result<(), String> {
        match self {
            ReadyOverlay::Pet(v) => r.begin_overlay_upload(v, v.texture_scale(), factors),
            ReadyOverlay::Dose(v) => r.begin_overlay_upload(v, v.texture_scale(), factors),
        }
    }
}

/// The functional overlay drawn over the CT: its uploaded volume (by
/// identity) and how it is drawn (`Functional3d::params`).
#[derive(Clone, PartialEq)]
struct OverlayDraw {
    volume: ReadyOverlay,
    params: OverlayParams,
}

impl OverlayDraw {
    /// The overlay of the CPU oracle: the native volume.
    fn overlay(&self) -> Overlay<'_> {
        Overlay {
            volume: self.volume.volume(),
            params: &self.params,
        }
    }
}

/// Test surfaces of a cell (`window.oxideviewerVrtDebugScene`, `?debug=1`):
/// masks on grids of its volume, the objects drawn from them, levels that
/// turn its PET into « Isosurfaces » (none: its render unchanged), and a
/// camera drawn instead of the cell's (none: the cell's). Masks compare by
/// identity.
#[derive(Clone)]
struct DebugScene {
    masks: Arc<Vec<MaskVolume>>,
    objects: Vec<SurfaceObject>,
    levels: Vec<IsoLevel>,
    camera: Option<DebugCamera>,
}

impl PartialEq for DebugScene {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.masks, &other.masks)
            && self.objects == other.objects
            && self.levels == other.levels
            && self.camera == other.camera
    }
}

/// What `oxideviewerVrtDebugScene` is given: mask grids (native boxes of
/// the cell's volume, the whole volume without one, reduced by `factors`),
/// spheres of coverage on their channels, PET levels (`[value, r, g, b]`,
/// modality values) and a camera.
#[derive(Deserialize)]
struct DebugSpec {
    #[serde(default)]
    textures: Vec<DebugTexture>,
    #[serde(default)]
    objects: Vec<DebugObject>,
    #[serde(default)]
    levels: Vec<[f64; 4]>,
    #[serde(default)]
    camera: Option<DebugCamera>,
}

/// A test camera (spec « vrt-rtplan » task 9: the shader's perspective ray
/// before the cell enters a beam's-eye view): `target`, rows `rotation`
/// (right, up, toward the observer), `eye` (none: orthographic) and the half
/// width `half_mm` around the target that fills the canvas' smaller side —
/// `scale = fit = min(w, h) / (2 × half_mm)`, as `Camera3D::beam_eye`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
struct DebugCamera {
    #[serde(default)]
    eye: Option<[f64; 3]>,
    target: [f64; 3],
    rotation: [[f64; 3]; 3],
    half_mm: f64,
}

impl DebugCamera {
    /// The camera on a canvas of `size` device pixels.
    fn camera(&self, size: (f64, f64)) -> Camera3D {
        let v = |[x, y, z]: [f64; 3]| Vec3::new(x, y, z);
        let half = if self.half_mm.is_finite() && self.half_mm > 0.0 {
            self.half_mm
        } else {
            oxideviewer_core::vrt::BEV_MIN_HALF_MM
        };
        let fit = size.0.min(size.1) / (2.0 * half);
        Camera3D {
            target: v(self.target),
            rotation: self.rotation.map(v),
            scale: fit,
            fit,
            eye: self.eye.map(v),
        }
    }
}

#[derive(Deserialize)]
struct DebugTexture {
    lo: Option<[usize; 3]>,
    hi: Option<[usize; 3]>,
    factors: [u32; 3],
}

#[derive(Deserialize)]
struct DebugObject {
    texture: usize,
    channel: usize,
    /// Centre (patient mm) and radius (mm) of the sphere: coverage ½ on it,
    /// ramping to 0 and 1 over a texel of the grid on either side.
    centre: [f64; 3],
    radius: f64,
    rgb: [u8; 3],
    alpha: f32,
    iso: f32,
    #[serde(default)]
    pickable: bool,
}

/// The scene of `spec` on the grid of `volume` (taken as the native grid);
/// `None` for an empty volume.
fn debug_scene(volume: &Volume, spec: &DebugSpec) -> Option<DebugScene> {
    let native = NativeGrid {
        dims: [volume.cols, volume.rows, volume.slices],
        origin: volume.origin,
        axes: [volume.row_cosines, volume.col_cosines, volume.normal],
        spacing: [volume.col_spacing, volume.row_spacing, volume.slice_spacing],
    };
    let whole = native.whole()?;
    let masks = spec
        .textures
        .iter()
        .enumerate()
        .map(|(t, texture)| {
            let bounds = IndexBox {
                lo: texture.lo.unwrap_or(whole.lo),
                hi: texture.hi.unwrap_or(whole.hi),
            };
            let grid = MaskGrid::new(&native, &bounds, texture.factors);
            let mut texels = vec![0u8; grid.dims.iter().product::<usize>() * MASK_CHANNELS];
            for object in &spec.objects {
                if object.texture == t && object.channel < MASK_CHANNELS {
                    paint_sphere(&grid, object, &mut texels);
                }
            }
            mask_from_texels(grid, &texels)
        })
        .collect();
    let objects = spec
        .objects
        .iter()
        .map(|o| SurfaceObject {
            texture: o.texture,
            channel: o.channel,
            rgb: o.rgb,
            alpha: o.alpha,
            iso: o.iso,
            pickable: o.pickable,
        })
        .collect();
    let levels = spec
        .levels
        .iter()
        .map(|&[value, r, g, b]| IsoLevel {
            value,
            rgb: [r as u8, g as u8, b as u8],
        })
        .collect();
    Some(DebugScene {
        masks: Arc::new(masks),
        objects,
        levels,
        camera: spec.camera,
    })
}

/// Writes the coverage of the sphere of `object` into its channel of the
/// `texels` of `grid`, over the texels its ramp can reach.
fn paint_sphere(grid: &MaskGrid, object: &DebugObject, texels: &mut [u8]) {
    let ramp = grid.spacing.iter().copied().fold(f64::INFINITY, f64::min);
    let [x, y, z] = object.centre;
    let centre = Vec3::new(x, y, z);
    let at = grid.world_to_index(centre);
    let reach = object.radius.abs() + 2.0 * ramp;
    let span = |a: usize| {
        let lo = (at[a] - reach / grid.spacing[a]).floor().max(0.0) as usize;
        let hi = ((at[a] + reach / grid.spacing[a]).ceil().max(0.0) as usize).min(grid.dims[a]);
        lo..hi.max(lo)
    };
    let [cols, rows, _] = grid.dims;
    for k in span(2) {
        for j in span(1) {
            for i in span(0) {
                let p = [i, j, k]
                    .iter()
                    .enumerate()
                    .fold(grid.origin, |p, (a, &n)| {
                        p + grid.axes[a].scale(n as f64 * grid.spacing[a])
                    });
                let coverage = (0.5 + (object.radius - (p - centre).norm()) / ramp).clamp(0.0, 1.0);
                texels[((k * rows + j) * cols + i) * MASK_CHANNELS + object.channel] =
                    (coverage * 255.0).round() as u8;
            }
        }
    }
}

/// Where the masks a cell uploads come from: the test scene (`?debug=1`), or
/// the CT's surfaces (`SurfaceStore`) at a build (`SurfaceSceneState::builds`)
/// and a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MaskSource {
    Debug,
    Scene { builds: u64, version: u64 },
}

/// Masks given to the renderer: the CPU copy (by identity) and its source.
#[derive(Clone)]
struct GivenMasks {
    masks: Arc<Vec<MaskVolume>>,
    source: MaskSource,
}

impl PartialEq for GivenMasks {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.masks, &other.masks) && self.source == other.source
    }
}

impl GivenMasks {
    /// The version `self` holds when `other` is a newer version of the same
    /// build of the CT's surfaces (same grids: an update uploads only the
    /// slices changed since); `None` for another build or the test scene.
    fn earlier_version_of(&self, other: &GivenMasks) -> Option<u64> {
        match (self.source, other.source) {
            (
                MaskSource::Scene { builds, version },
                MaskSource::Scene {
                    builds: b,
                    version: v,
                },
            ) if builds == b
                && version <= v
                && self.masks.len() == other.masks.len()
                && self
                    .masks
                    .iter()
                    .zip(other.masks.iter())
                    .all(|(a, b)| a.grid == b.grid) =>
            {
                Some(version)
            }
            _ => None,
        }
    }
}

/// Every slice of every texture of `masks`.
fn every_slice(masks: &[MaskVolume]) -> Vec<(usize, std::ops::Range<usize>)> {
    masks
        .iter()
        .enumerate()
        .map(|(t, m)| (t, 0..m.grid.dims[2]))
        .collect()
}

/// An object drawn from the CT's surfaces: its key, its `data-vrt-picked`
/// (`SurfaceKey::attr`) and its name.
#[derive(Debug, Clone, PartialEq)]
struct ObjectInfo {
    key: SurfaceKey,
    attr: String,
    name: String,
}

/// The surfaces drawn over the CT: masks complete on the GPU and the objects
/// drawn from them (`surface_objects`, or the test scene's), with what each
/// one is (`None`: a test object, or a channel whose object is gone).
#[derive(Clone)]
struct SurfaceDraw {
    given: GivenMasks,
    objects: Vec<SurfaceObject>,
    infos: Vec<Option<ObjectInfo>>,
}

impl PartialEq for SurfaceDraw {
    fn eq(&self, other: &Self) -> bool {
        self.given == other.given && self.objects == other.objects && self.infos == other.infos
    }
}

impl SurfaceDraw {
    /// `data-vrt-picked` and the name of what `pick` lies on.
    fn picked(&self, pick: &ScenePick) -> (String, Option<SurfaceKey>, Option<String>) {
        let keys: Vec<Option<SurfaceKey>> = self
            .infos
            .iter()
            .map(|i| i.as_ref().map(|i| i.key.clone()))
            .collect();
        let key = hit_key(pick.hit, &keys);
        let info = match pick.hit {
            Hit::Surface(o) => self.infos.get(o).cloned().flatten(),
            Hit::Ct | Hit::Overlay => None,
        };
        let attr = match &info {
            Some(info) => info.attr.clone(),
            None => hit_attr(pick.hit, None, &[]),
        };
        (attr, key, info.map(|i| i.name))
    }
}

/// What the last full-quality image was cast from (the in-page oracle's input).
#[derive(Clone)]
struct LastDraw {
    volume: Arc<VrtVolume>,
    camera: Camera3D,
    params: RenderParams,
    size: (u32, u32),
    /// The PET or the dose drawn in it.
    overlay: Option<OverlayDraw>,
    /// The surfaces drawn in it (the CT's, or the test scene's).
    surfaces: Option<SurfaceDraw>,
}

impl LastDraw {
    /// The scene the oracle hooks and the double-click cast: its PET or its
    /// dose, and its surfaces.
    fn scene(&self) -> Scene<'_> {
        Scene {
            overlay: self.overlay.as_ref().map(OverlayDraw::overlay),
            surfaces: self.surfaces.as_ref().map(|d| Surfaces {
                masks: &d.given.masks,
                objects: &d.objects,
            }),
        }
    }

    /// What `pick` lies on: `data-vrt-picked`, the key and the name of a
    /// surface.
    fn picked(&self, pick: &ScenePick) -> (String, Option<SurfaceKey>, Option<String>) {
        match &self.surfaces {
            Some(d) => d.picked(pick),
            None => (hit_attr(pick.hit, None, &[]), None, None),
        }
    }
}

/// What the last full-quality image showed: the state, size, overlay (PET
/// or dose), surfaces and test scene it was asked for, whether the overlay is
/// in it (its texture complete and drawn), whether its surfaces are (their
/// masks complete on the GPU, an object shown), and whether the whole test
/// scene is (its masks and its PET).
#[derive(Clone, PartialEq)]
struct Drawn {
    state: VrtState,
    size: (u32, u32),
    overlay: Option<OverlayDraw>,
    overlay_drawn: bool,
    surfaces: Option<SurfaceDraw>,
    surfaces_drawn: bool,
    scene: Option<DebugScene>,
    scene_drawn: bool,
}

impl Drawn {
    /// Whether it shows the cell's PET (`dose` false) or its dose (`dose`
    /// true).
    fn shows_overlay(&self, dose: bool) -> bool {
        self.overlay_drawn
            && self
                .overlay
                .as_ref()
                .is_some_and(|o| o.volume.is_dose() == dose)
    }
}

/// The PET attributes of `div.viewport.vrt`, absent without a PET.
const PET_ATTRIBUTES: [&str; 7] = [
    "data-vrt-pet",
    "data-vrt-pet-ready",
    "data-vrt-pet-render",
    "data-vrt-pet-visible",
    "data-vrt-pet-window",
    "data-vrt-pet-threshold",
    "data-vrt-pet-reduction",
];

/// The dose attributes of `div.viewport.vrt`, absent without a dose drawn in
/// the cell.
const DOSE_ATTRIBUTES: [&str; 6] = [
    "data-vrt-dose",
    "data-vrt-dose-ready",
    "data-vrt-dose-render",
    "data-vrt-dose-levels",
    "data-vrt-dose-window",
    "data-vrt-dose-visible",
];

/// The beam's-eye view attributes of `div.viewport.vrt`, absent out of one.
const BEV_ATTRIBUTES: [&str; 5] = [
    "data-vrt-bev",
    "data-vrt-bev-plan",
    "data-vrt-bev-beam",
    "data-vrt-bev-point",
    "data-vrt-bev-layer",
];

type Renderer = SendWrapper<Rc<RefCell<Option<VolumeRenderer>>>>;

/// A mounted 3D cell for the debug hooks: its mount id, its last
/// full-quality image and its test scene.
#[derive(Clone, Copy)]
struct OracleEntry {
    mount: u64,
    last: StoredValue<Option<LastDraw>>,
    scene: RwSignal<Option<DebugScene>>,
}

thread_local! {
    /// The mounted 3D cells, by cell index.
    static ORACLES: RefCell<HashMap<usize, OracleEntry>> = RefCell::new(HashMap::new());
    static NEXT_MOUNT: Cell<u64> = const { Cell::new(0) };
    static HOOKS_INSTALLED: Cell<bool> = const { Cell::new(false) };
}

fn oracle_entry(cell: f64) -> Option<OracleEntry> {
    if cell.is_nan() || cell < 0.0 {
        return None;
    }
    let cell = cell as usize;
    ORACLES.with_borrow(|m| m.get(&cell).copied())
}

fn last_draw_of(cell: f64) -> Option<LastDraw> {
    oracle_entry(cell).and_then(|entry| entry.last.try_get_value().flatten())
}

/// Installs `window.oxideviewerVrtOracle`, `window.oxideviewerVrtOracleAs`,
/// `window.oxideviewerVrtPick`,
/// `window.oxideviewerVrtPickScene` and `window.oxideviewerVrtDebugScene` once
/// per page (`?debug=1` only).
fn install_debug_hooks() {
    if HOOKS_INSTALLED.with(|i| i.replace(true)) {
        return;
    }
    let oracle = Closure::<dyn Fn(f64, f64, f64) -> JsValue>::new(|cell, x, y| {
        let Some(d) = last_draw_of(cell) else {
            return JsValue::NULL;
        };
        let inside = x >= 0.0 && y >= 0.0 && x < f64::from(d.size.0) && y < f64::from(d.size.1);
        if !inside {
            return JsValue::NULL;
        }
        let rgba = raycast_pixel_scene(
            &d.volume.volume,
            &d.scene(),
            &d.camera,
            &d.params,
            d.size,
            x as u32,
            y as u32,
        );
        js_sys::Uint8Array::from(&rgba[..]).into()
    });
    // The same scene cast on a canvas of `width × height` device pixels
    // framed as the last full image (its scale × the ratio of the smaller
    // sides), with or without jitter: the e2e compare it with a table printed
    // under those conditions (`MR_EXPECTED`: 256 × 256, no jitter).
    let oracle_as = Closure::<dyn Fn(f64, f64, f64, bool, f64, f64) -> JsValue>::new(
        |cell, width, height, jitter, x, y| {
            let Some(d) = last_draw_of(cell) else {
                return JsValue::NULL;
            };
            let sides = (1.0..=8192.0).contains(&width) && (1.0..=8192.0).contains(&height);
            if !sides || !(x >= 0.0 && y >= 0.0 && x < width && y < height) {
                return JsValue::NULL;
            }
            let size = (width as u32, height as u32);
            let ratio = f64::from(size.0.min(size.1)) / f64::from(d.size.0.min(d.size.1).max(1));
            let mut camera = d.camera;
            camera.scale *= ratio;
            camera.fit *= ratio;
            let mut params = d.params.clone();
            params.jitter = jitter;
            let rgba = raycast_pixel_scene(
                &d.volume.volume,
                &d.scene(),
                &camera,
                &params,
                size,
                x as u32,
                y as u32,
            );
            js_sys::Uint8Array::from(&rgba[..]).into()
        },
    );
    let picker = Closure::<dyn Fn(f64, f64, f64) -> JsValue>::new(|cell, x, y| {
        let Some(d) = last_draw_of(cell) else {
            return JsValue::NULL;
        };
        match pick_scene(
            &d.volume.volume,
            &d.scene(),
            &d.camera,
            &d.params,
            d.size,
            (x, y),
        ) {
            Some(p) => js_sys::Float64Array::from(&[p.point.x, p.point.y, p.point.z][..]).into(),
            None => JsValue::NULL,
        }
    });
    // The same pick with what it lies on: `{point, hit, key, name}`.
    let scene_picker = Closure::<dyn Fn(f64, f64, f64) -> JsValue>::new(|cell, x, y| {
        let Some(d) = last_draw_of(cell) else {
            return JsValue::NULL;
        };
        let Some(p) = pick_scene(
            &d.volume.volume,
            &d.scene(),
            &d.camera,
            &d.params,
            d.size,
            (x, y),
        ) else {
            return JsValue::NULL;
        };
        let (attr, key, name) = d.picked(&p);
        let hit = match p.hit {
            Hit::Ct => "ct",
            Hit::Overlay => "overlay",
            Hit::Surface(_) => "surface",
        };
        let json = serde_json::json!({
            "point": [p.point.x, p.point.y, p.point.z],
            "hit": hit,
            "key": key.map(|_| attr),
            "name": name,
        });
        js_sys::JSON::parse(&json.to_string()).unwrap_or(JsValue::NULL)
    });
    // The test scene of a cell (`null` or `undefined`: none); whether it was
    // set (a cell with an image, a spec that reads).
    let scene = Closure::<dyn Fn(f64, JsValue) -> bool>::new(|cell, spec: JsValue| {
        let Some(entry) = oracle_entry(cell) else {
            return false;
        };
        if spec.is_null() || spec.is_undefined() {
            return entry.scene.try_set(None).is_none();
        }
        let Some(d) = entry.last.try_get_value().flatten() else {
            return false;
        };
        let spec = js_sys::JSON::stringify(&spec)
            .ok()
            .and_then(|json| json.as_string())
            .and_then(|json| serde_json::from_str::<DebugSpec>(&json).ok());
        match spec.and_then(|spec| debug_scene(&d.volume.volume, &spec)) {
            Some(scene) => entry.scene.try_set(Some(scene)).is_none(),
            None => false,
        }
    });
    let window = window();
    let _ = js_sys::Reflect::set(&window, &"oxideviewerVrtOracle".into(), oracle.as_ref());
    let _ = js_sys::Reflect::set(
        &window,
        &"oxideviewerVrtOracleAs".into(),
        oracle_as.as_ref(),
    );
    let _ = js_sys::Reflect::set(&window, &"oxideviewerVrtPick".into(), picker.as_ref());
    let _ = js_sys::Reflect::set(
        &window,
        &"oxideviewerVrtPickScene".into(),
        scene_picker.as_ref(),
    );
    let _ = js_sys::Reflect::set(&window, &"oxideviewerVrtDebugScene".into(), scene.as_ref());
    // Kept for the page's lifetime, as the functions they back.
    oracle.forget();
    oracle_as.forget();
    picker.forget();
    scene_picker.forget();
    scene.forget();
}

/// What the uploads of the textures report to their cell.
#[derive(Clone, Copy)]
struct UploadSignals {
    /// The CT volume given to `begin_upload`.
    uploading: StoredValue<Option<Arc<VrtVolume>>>,
    /// Slabs uploaded and their total, while uploading.
    upload: RwSignal<Option<(usize, usize)>>,
    /// The CT volume once its texture is complete.
    uploaded: RwSignal<Option<Arc<VrtVolume>>>,
    error: RwSignal<Option<String>>,
    /// The same for the PET or the dose (`begin_overlay_upload`), uploaded
    /// after the CT.
    overlay_uploading: StoredValue<Option<ReadyOverlay>>,
    overlay_upload: RwSignal<Option<(usize, usize)>>,
    overlay_uploaded: RwSignal<Option<ReadyOverlay>>,
    overlay_error: RwSignal<Option<String>>,
    /// The same for the masks of the surfaces (`set_masks`, `update_masks`),
    /// uploaded after the overlay: the masks given, those whose every texel is
    /// on the GPU, the first upload's slabs, its failure.
    masks_uploading: StoredValue<Option<GivenMasks>>,
    masks_uploaded: RwSignal<Option<GivenMasks>>,
    masks_upload: RwSignal<Option<(usize, usize)>>,
    masks_error: RwSignal<Option<String>>,
    /// An animation frame is requested for the next slab.
    scheduled: StoredValue<bool>,
}

/// Uploads the next slab at the next animation frame — the CT's, then the
/// overlay's, then the masks' (`VolumeRenderer::upload_step`: one in all per
/// call) — then the following ones until every texture is complete: one
/// frame requested at a time, whichever upload asks; stops when the cell is
/// gone (its values disposed). A volume given to the renderer again replaces
/// its upload.
fn upload_next(renderer: Renderer, signals: UploadSignals) {
    if signals.scheduled.try_get_value() != Some(false) {
        return;
    }
    signals.scheduled.set_value(true);
    request_animation_frame(move || {
        if signals
            .scheduled
            .try_update_value(|scheduled| *scheduled = false)
            .is_none()
        {
            return;
        }
        let more = {
            let mut slot = renderer.borrow_mut();
            let Some(r) = slot.as_mut() else {
                return;
            };
            if !r.upload_pending() {
                // Nothing left to upload (an upload asked for what is already
                // there): where both stand is published all the same, so the
                // cell never stays at « Préparation … 0 % ».
                report_upload(r, r.upload_progress(), signals);
                return;
            }
            let progress = r.upload_step();
            report_upload(r, progress, signals);
            r.upload_pending()
        };
        if more {
            upload_next(renderer, signals);
        }
    });
}

/// Publishes where the uploads of `r` stand after a slab (`progress` is the
/// CT's): the CT's progress, its volume once complete or its failure, then
/// the same for the masks (the masks given once their last slab is up) and
/// the overlay. Signals are written only when they change.
fn report_upload(r: &VolumeRenderer, progress: UploadProgress, s: UploadSignals) {
    if let Some(e) = r.error() {
        if s.upload.with_untracked(Option::is_some) {
            s.upload.set(None);
        }
        if s.error.with_untracked(|x| x.as_deref() != Some(e)) {
            s.error.set(Some(e.to_owned()));
        }
    } else if r.is_ready() {
        if s.upload.with_untracked(Option::is_some) {
            s.upload.set(None);
        }
        if s.uploaded.with_untracked(Option::is_none) {
            s.uploaded.set(s.uploading.get_value());
        }
    } else {
        s.upload.set(Some((progress.done, progress.total)));
    }
    let masks_progress = r.masks_progress().map(|p| (p.done, p.total));
    if s.masks_upload.with_untracked(|u| *u != masks_progress) {
        s.masks_upload.set(masks_progress);
    }
    if let Some(e) = r.masks_error() {
        if s.masks_error.with_untracked(|x| x.as_deref() != Some(e)) {
            s.masks_error.set(Some(e.to_owned()));
        }
    } else if r.masks_ready() {
        let masks = s.masks_uploading.get_value();
        if s.masks_uploaded.with_untracked(|u| *u != masks) {
            s.masks_uploaded.set(masks);
        }
    }
    let Some(overlay) = r.overlay_progress() else {
        return;
    };
    if let Some(e) = r.overlay_error() {
        if s.overlay_upload.with_untracked(Option::is_some) {
            s.overlay_upload.set(None);
        }
        if s.overlay_error.with_untracked(|x| x.as_deref() != Some(e)) {
            s.overlay_error.set(Some(e.to_owned()));
        }
    } else if r.overlay_ready() {
        if s.overlay_upload.with_untracked(Option::is_some) {
            s.overlay_upload.set(None);
        }
        if s.overlay_uploaded.with_untracked(Option::is_none) {
            s.overlay_uploaded.set(s.overlay_uploading.get_value());
        }
    } else {
        s.overlay_upload.set(Some((overlay.done, overlay.total)));
    }
}

/// What a drag does, from its button and modifiers.
#[derive(Debug, Clone, Copy, PartialEq)]
enum DragKind {
    Rotate,
    Pan,
    /// Shift of the transfer function / opacity, or window in MIP / MinIP.
    Transfer,
    /// Window of the fused PET, or of the dose wash (Shift + right drag,
    /// Ctrl + Shift + left drag).
    OverlayWindow,
}

#[component]
pub fn VolumeViewport(
    index: usize,
    /// Store of the series shown.
    store: SeriesStore,
    /// Its 3D volume, as built by the workspace.
    volume: Signal<Option<OverlayVolumeState<VrtVolume>>>,
    /// View and settings of the cell (`None` until the workspace sets them).
    state: RwSignal<Option<VrtState>>,
    /// The workspace's crosshair, marked when it lies in this volume.
    crosshair: Signal<Option<Crosshair>>,
    /// Called with the point a double-click picks on the rendered surface and
    /// the object it lies on, if any (the workspace moves the crosshair and
    /// the synced stacks, and selects a structure in its set).
    on_pick: Callback<(Vec3, Option<SurfaceKey>)>,
    /// Set once a renderer has read the GPU's limits
    /// (`vrt::set_max_texture_size`): the workspace builds the 3D volumes,
    /// whose reduction depends on them, only then.
    limits_read: RwSignal<bool>,
    /// Counts the keys that turned the view of the active 3D cell (arrows,
    /// standard views): each one draws fast images, then the full one.
    turns: Signal<u64>,
    /// The PET of the cell (fused onto the CT shown, `PetMode::Fusion`).
    pet: RwSignal<Option<PetDisplay>>,
    /// Its volume, as built by the workspace for any fused cell.
    pet_volume: Signal<Option<PetVolumeState>>,
    /// The dose of the cell (overlaid on the CT shown, `DoseMode::Fusion`),
    /// drawn when no PET is fused in it (one functional overlay per 3D cell,
    /// `vrt::one_functional`).
    dose: RwSignal<Option<DoseDisplay>>,
    /// Its volume, reference and instances, as the workspace builds them for
    /// any cell (`dose_overlays`).
    dose_overlay: Signal<Option<DoseOverlay>>,
    /// The masks of the CT's surfaces and the candidates of the tabs
    /// (`SurfaceStore::state`).
    surfaces: Signal<Option<SurfaceSceneState>>,
    /// The structure sets drawn on the CT, in loading order (the ranks of
    /// `SurfaceKey::attr`).
    structure_sets: Signal<Vec<StructureSet>>,
    /// What the cell says of the functional overlay its last one replaced
    /// (one PET or dose per 3D cell, `vrt-overlay-note`).
    overlay_note: Signal<Option<OverlayNote>>,
    /// The beams and isocentres of the shown plans of the CT's frame of
    /// reference, and the cell's beam's-eye view (`Plans::scene_3d`, a
    /// `Memo` of the workspace): lines over the image (`VrtMarks`).
    plan: Signal<PlanScene3d>,
    /// Called with (plan SOP, beam number) when the name of a beam is
    /// clicked (the workspace chooses it in the « Plan » tab).
    on_select_beam: Callback<(String, Option<i32>)>,
    /// Called with (plan SOP, beam number) when the name of a beam is
    /// double-clicked (its beam's-eye view).
    on_beam_view: Callback<(String, Option<i32>)>,
    /// The MPR planes shown in other cells (« MPR + 3D », BF-04 task 8): those of this
    /// volume's series are outlined over the image.
    mpr_planes: Signal<Vec<crate::mpr_orientations::PlaneOutline>>,
    debug: bool,
) -> impl IntoView {
    let viewport_ref = NodeRef::<html::Div>::new();
    let canvas_ref = NodeRef::<html::Canvas>::new();
    let size = RwSignal::new((0u32, 0u32));
    // The texts at the edges grow with the viewport (`--overlay-font`).
    Effect::new(move |_| {
        let size = size.get();
        if let Some(node) = viewport_ref.get() {
            crate::components::layout::set_overlay_font(
                &node,
                size,
                crate::components::viewport::device_pixel_ratio(),
            );
        }
    });
    let renderer: Renderer = SendWrapper::new(Rc::new(RefCell::new(None)));
    let error = RwSignal::new(None::<String>);
    // The browser took the WebGL context back (`render::context`): the renderer and every
    // uploaded texture are gone; once it gives it back, a new renderer uploads the volume, the
    // overlay and the masks again.
    let gl_lost = RwSignal::new(false);
    // The volume whose texture is complete on the GPU.
    let uploaded = RwSignal::new(None::<Arc<VrtVolume>>);
    // Slabs uploaded so far, while uploading.
    let upload = RwSignal::new(None::<(usize, usize)>);
    let interactive = RwSignal::new(false);
    let settle = StoredValue::new(None::<TimeoutHandle>);
    // Full-quality images drawn, and the state and size of the last one.
    let draws = RwSignal::new(0u64);
    let drawn = RwSignal::new(None::<Drawn>);
    let last_full = StoredValue::new(None::<LastDraw>);
    let draw_ms = RwSignal::new(0.0f64);
    // The overlay (PET or dose) whose texture is complete on the GPU, its
    // upload's progress and failure, and the reduction it was uploaded with.
    let overlay_uploaded = RwSignal::new(None::<ReadyOverlay>);
    let overlay_upload = RwSignal::new(None::<(usize, usize)>);
    let overlay_error = RwSignal::new(None::<String>);
    let overlay_factors = RwSignal::new(None::<[u32; 3]>);
    // The test scene (`?debug=1` only).
    let scene = RwSignal::new(None::<DebugScene>);
    // The masks complete on the GPU, the first upload's slabs, its failure.
    let masks_uploaded = RwSignal::new(None::<GivenMasks>);
    let masks_upload = RwSignal::new(None::<(usize, usize)>);
    let masks_error = RwSignal::new(None::<String>);
    // The CT's surfaces as the store publishes them.
    let surface_scene = Memo::new(move |_| surfaces.get());
    // What the last double-click picked: `data-vrt-picked`, the name of the
    // object it lies on and its key; `None` once a double-click picks
    // nothing, or once that object is no longer drawn.
    let picked = RwSignal::new(None::<(String, Option<String>, Option<SurfaceKey>)>);
    // The last stroke on the CT ended (`settled`) at that time, the masks
    // then at that version (`?debug=1`), and how long the masks it changed
    // took to be on the GPU.
    let stroke_end = StoredValue::new(None::<(f64, u64)>);
    let update_ms = RwSignal::new(None::<f64>);
    // What the marks above the image draw (`data-vrt-marks`).
    let marks_drawn = RwSignal::new(MarksDrawn::default());
    // What the cell's beam's-eye view looks from (`PlanScene3d::bev`): its
    // camera comes from it, and its banner and attributes.
    let bev_target = Memo::new(move |_| plan.with(|p| p.bev.clone()));
    let in_bev = Memo::new(move |_| state.with(|s| s.as_ref().is_some_and(|s| s.bev.is_some())));

    if debug {
        install_debug_hooks();
        let mount = NEXT_MOUNT.with(|n| {
            let id = n.get();
            n.set(id + 1);
            id
        });
        let entry = OracleEntry {
            mount,
            last: last_full,
            scene,
        };
        ORACLES.with_borrow_mut(|m| _ = m.insert(index, entry));
        on_cleanup(move || {
            ORACLES.with_borrow_mut(|m| {
                if m.get(&index).is_some_and(|e| e.mount == mount) {
                    m.remove(&index);
                }
            });
        });
    }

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

    // The renderer, as soon as the canvas is there: it records the GPU's
    // texture size before the volume is reduced to fit it, and a context
    // that cannot be made shows at once.
    let renderer_made = RwSignal::new(false);
    {
        let renderer = renderer.clone();
        Effect::new(move |_| {
            let Some(canvas) = canvas_ref.get() else {
                return;
            };
            if gl_lost.get() {
                return;
            }
            let mut slot = renderer.borrow_mut();
            if slot.is_some() {
                return;
            }
            match VolumeRenderer::new(&canvas) {
                Ok(r) => {
                    *slot = Some(r);
                    drop(slot);
                    renderer_made.set(true);
                    if !limits_read.get_untracked() {
                        limits_read.set(true);
                    }
                }
                // Born lost (too many contexts, no GPU memory left): made once the browser
                // restores it.
                Err(e) if e == crate::render::CONTEXT_LOST => gl_lost.set(true),
                Err(e) => error.set(Some(e)),
            }
        });
    }

    // The built volume, once there.
    let ready = Memo::new(move |_| {
        volume.with(|v| v.as_ref().and_then(|s| s.ready().cloned()).map(ReadyVolume))
    });
    // The modality of the series (its presets), and why its built volume is
    // not drawn (an MR without signal or beyond the texture's range): never
    // uploaded, the cell says why.
    let modality =
        Memo::new(move |_| state.with(|s| s.as_ref().map_or(Modality3d::Ct, |s| s.modality)));
    let refusal = Memo::new(move |_| {
        let modality = modality.get();
        ready.with(|r| {
            r.as_ref()
                .and_then(|ReadyVolume(v)| volume_refusal(v, modality))
        })
    });

    // The functional overlay of the cell (one per 3D cell, `one_functional`):
    // its fused PET, else its fused dose (whose overlay is read once per
    // change, not by every reader).
    let pet_fused =
        Memo::new(move |_| pet.with(|d| d.as_ref().is_some_and(|d| d.mode == PetMode::Fusion)));
    let dose_overlay = Memo::new(move |_| dose_overlay.get());
    let dose_fused = Memo::new(move |_| {
        !pet_fused.get() && dose.with(|d| d.as_ref().is_some_and(|d| d.mode == DoseMode::Fusion))
    });
    // Its built volume, once there (the dose's before its reference: the
    // texture goes up while the plan is read).
    let overlay_ready = Memo::new(move |_| -> Option<ReadyOverlay> {
        if pet_fused.get() {
            return pet_volume.with(|v| {
                v.as_ref()
                    .and_then(|s| s.ready().cloned())
                    .map(ReadyOverlay::Pet)
            });
        }
        if !dose_fused.get() {
            return None;
        }
        dose_overlay.with(|o| {
            o.as_ref()
                .and_then(|o| o.state.ready().cloned())
                .map(ReadyOverlay::Dose)
        })
    });

    // Upload of the volume's texture: `begin_upload`, then one slab per
    // animation frame (`upload_next`).
    let signals = UploadSignals {
        uploading: StoredValue::new(None),
        upload,
        uploaded,
        error,
        overlay_uploading: StoredValue::new(None),
        overlay_upload,
        overlay_uploaded,
        overlay_error,
        masks_uploading: StoredValue::new(None),
        masks_uploaded,
        masks_upload,
        masks_error,
        scheduled: StoredValue::new(false),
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
                    signals.uploading.try_set_value(None);
                    signals.overlay_uploading.try_set_value(None);
                    signals.masks_uploading.try_set_value(None);
                    upload.try_set(None);
                    overlay_upload.try_set(None);
                    masks_upload.try_set(None);
                    uploaded.try_set(None);
                    overlay_uploaded.try_set(None);
                    masks_uploaded.try_set(None);
                    renderer_made.try_set(false);
                    gl_lost.try_set(true);
                },
                move || {
                    gl_lost.try_set(false);
                },
            );
            context_watch.set_value(Some(SendWrapper::new(watch)));
        });
    }
    // Whether the context is lost, for the tests.
    Effect::new(move |_| {
        let lost = gl_lost.get();
        if let Some(node) = viewport_ref.get() {
            let _ = node.set_attribute("data-gl-lost", if lost { "true" } else { "false" });
        }
    });
    {
        let renderer = renderer.clone();
        Effect::new(move |_| {
            let Some(ReadyVolume(volume)) = ready.get() else {
                return;
            };
            if refusal.get().is_some() {
                if uploaded.with_untracked(Option::is_some) {
                    uploaded.set(None);
                }
                return;
            }
            if !renderer_made.get() {
                return;
            }
            {
                let mut slot = renderer.borrow_mut();
                let Some(r) = slot.as_mut() else {
                    return;
                };
                if uploaded.with_untracked(|u| u.as_ref().is_some_and(|u| Arc::ptr_eq(u, &volume)))
                {
                    return;
                }
                uploaded.set(None);
                if let Err(e) = r.begin_upload(&volume) {
                    error.set(Some(e));
                    return;
                }
                signals.uploading.set_value(Some(volume));
            }
            upload.set(Some((0, 0)));
            upload_next(renderer.clone(), signals);
        });
    }

    // Upload of the overlay's texture once the CT's is complete (its image
    // first): `begin_overlay_upload` of the very volume of the 2D fusion or
    // dose (another one replaces it), then its slabs after the CT's; no
    // overlay (or one still being built): its texture and table freed.
    let ct_uploaded = Memo::new(move |_| uploaded.with(Option::is_some));
    {
        let renderer = renderer.clone();
        Effect::new(move |_| {
            let wanted = overlay_ready.get();
            let ct = ct_uploaded.get();
            if !renderer_made.get() {
                return;
            }
            let begun = {
                let mut slot = renderer.borrow_mut();
                let Some(r) = slot.as_mut() else {
                    return;
                };
                let Some(wanted) = wanted else {
                    r.clear_overlay();
                    signals.overlay_uploading.set_value(None);
                    if overlay_upload.with_untracked(Option::is_some) {
                        overlay_upload.set(None);
                    }
                    if overlay_uploaded.with_untracked(Option::is_some) {
                        overlay_uploaded.set(None);
                    }
                    if overlay_error.with_untracked(Option::is_some) {
                        overlay_error.set(None);
                    }
                    if overlay_factors.with_untracked(Option::is_some) {
                        overlay_factors.set(None);
                    }
                    return;
                };
                if !ct {
                    return;
                }
                let same = signals
                    .overlay_uploading
                    .with_value(|u| u.as_ref() == Some(&wanted));
                if same {
                    return;
                }
                if overlay_uploaded.with_untracked(Option::is_some) {
                    overlay_uploaded.set(None);
                }
                if overlay_error.with_untracked(Option::is_some) {
                    overlay_error.set(None);
                }
                // `Functional3d::reduction`, of the very volume uploaded.
                let factors = overlay_3d_reduction(wanted.volume());
                match wanted.begin_upload(r, factors) {
                    Ok(()) => {
                        signals.overlay_uploading.set_value(Some(wanted));
                        overlay_factors.set(Some(factors));
                        true
                    }
                    Err(e) => {
                        signals.overlay_uploading.set_value(None);
                        overlay_factors.set(None);
                        overlay_error.set(Some(e));
                        false
                    }
                }
            };
            if begun {
                overlay_upload.set(Some((0, 0)));
                upload_next(renderer.clone(), signals);
            }
        });
    }

    // The masks the cell draws: the test scene's (`?debug=1`, while set; none
    // for a scene of PET levels alone), else those of the CT's surfaces (none
    // before their first build).
    let wanted_masks = Memo::new(move |_| -> Option<GivenMasks> {
        if let Some(masks) = scene.with(|s| s.as_ref().map(|s| s.masks.clone())) {
            return (!masks.is_empty()).then_some(GivenMasks {
                masks,
                source: MaskSource::Debug,
            });
        }
        surface_scene.with(|s| {
            let s = s.as_ref().filter(|s| !s.masks.is_empty())?;
            Some(GivenMasks {
                masks: s.masks.clone(),
                source: MaskSource::Scene {
                    builds: s.builds,
                    version: s.version,
                },
            })
        })
    });

    // Upload of the masks once the CT's texture is complete, their slabs
    // after the CT's and the overlay's: a newer version of the masks given (same
    // build) uploads the slices changed since (`changes_since`, every slice
    // when they do not go back that far; the textures stay drawn meanwhile),
    // other masks are given whole (`set_masks`: drawn once complete); no
    // masks: their textures freed.
    {
        let renderer = renderer.clone();
        Effect::new(move |_| {
            let wanted = wanted_masks.get();
            let ct = ct_uploaded.get();
            if !renderer_made.get() {
                return;
            }
            let begun = {
                let mut slot = renderer.borrow_mut();
                let Some(r) = slot.as_mut() else {
                    return;
                };
                match wanted {
                    None => {
                        r.clear_masks();
                        signals.masks_uploading.set_value(None);
                        if masks_uploaded.with_untracked(Option::is_some) {
                            masks_uploaded.set(None);
                        }
                        if masks_upload.with_untracked(Option::is_some) {
                            masks_upload.set(None);
                        }
                        if masks_error.with_untracked(Option::is_some) {
                            masks_error.set(None);
                        }
                        false
                    }
                    Some(_) if !ct => false,
                    Some(wanted) => {
                        let given = signals.masks_uploading.get_value();
                        if given.as_ref() == Some(&wanted) {
                            false
                        } else {
                            let from = given
                                .as_ref()
                                .filter(|_| r.masks_error().is_none())
                                .and_then(|g| g.earlier_version_of(&wanted));
                            match from {
                                Some(from) => {
                                    let changes = surface_scene
                                        .with_untracked(|s| {
                                            s.as_ref().and_then(|s| s.changes_since(from))
                                        })
                                        .unwrap_or_else(|| every_slice(&wanted.masks));
                                    r.update_masks(&wanted.masks, &changes);
                                    signals.masks_uploading.set_value(Some(wanted));
                                    true
                                }
                                None => {
                                    if masks_uploaded.with_untracked(Option::is_some) {
                                        masks_uploaded.set(None);
                                    }
                                    if masks_error.with_untracked(Option::is_some) {
                                        masks_error.set(None);
                                    }
                                    match r.set_masks(&wanted.masks) {
                                        Ok(()) => {
                                            signals.masks_uploading.set_value(Some(wanted));
                                            masks_upload
                                                .set(r.masks_progress().map(|p| (p.done, p.total)));
                                            true
                                        }
                                        Err(e) => {
                                            signals.masks_uploading.set_value(None);
                                            masks_error.set(Some(e));
                                            false
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            };
            if begun {
                upload_next(renderer.clone(), signals);
            }
        });
    }

    // The surfaces drawn: the objects of the masks complete on the GPU — the
    // test scene's, or those of the CT's surfaces of the same build
    // (`surface_objects`: eyes, colours, opacity of the tabs and the state;
    // uniforms only).
    let surface_draw = Memo::new(move |_| -> Option<SurfaceDraw> {
        let given = masks_uploaded.get()?;
        match given.source {
            MaskSource::Debug => {
                let objects = scene.with(|s| {
                    s.as_ref()
                        .filter(|s| Arc::ptr_eq(&s.masks, &given.masks))
                        .map(|s| s.objects.clone())
                })?;
                let infos = vec![None; objects.len()];
                Some(SurfaceDraw {
                    given,
                    objects,
                    infos,
                })
            }
            MaskSource::Scene { builds, .. } => {
                let sets: Vec<String> =
                    structure_sets.with(|v| v.iter().map(|s| s.sop_uid.clone()).collect());
                surface_scene.with(|s| {
                    let s = s.as_ref().filter(|s| s.builds == builds)?;
                    let objects = state.with(|st| {
                        st.as_ref()
                            .map(|st| surface_objects(&s.candidates, &s.keys, &s.plan, st))
                    })?;
                    let infos = object_keys(&s.keys, &s.plan)
                        .into_iter()
                        .map(|key| {
                            key.map(|key| ObjectInfo {
                                attr: key.attr(&sets),
                                name: key_names(&s.candidates, std::slice::from_ref(&key))
                                    .pop()
                                    .unwrap_or_default(),
                                key,
                            })
                        })
                        .collect();
                    Some(SurfaceDraw {
                        given: given.clone(),
                        objects,
                        infos,
                    })
                })
            }
        }
    });

    // The overlay drawn over the CT: the uploaded texture of the cell's PET
    // or dose (not one being replaced) and what its `Functional3d` draws —
    // the PET: the state's render and threshold, the display's window, table
    // and opacity; the dose: its isosurfaces or its wash, once its reference
    // is known —; `None` hidden or transparent. A test scene with levels
    // draws it in « Isosurfaces » of them.
    let overlay_draw = Memo::new(move |_| -> Option<OverlayDraw> {
        let volume = overlay_uploaded.get()?;
        let current = overlay_ready.with(|r| r.as_ref() == Some(&volume));
        if !current {
            return None;
        }
        let functional = match &volume {
            ReadyOverlay::Pet(v) => Functional3d::Pet {
                display: pet.get()?,
                volume: v.clone(),
            },
            ReadyOverlay::Dose(v) => Functional3d::Dose {
                display: dose.get()?,
                volume: v.clone(),
                reference: dose_overlay.with(|o| o.as_ref().and_then(|o| o.reference.clone()))?,
            },
        };
        let mut params = state.with(|s| functional.params(s.as_ref()?))?;
        if let Some(levels) = scene.with(|s| {
            s.as_ref()
                .filter(|s| !s.levels.is_empty())
                .map(|s| s.levels.clone())
        }) {
            params.render = OverlayRender::Isosurfaces;
            params.levels = levels;
        }
        Some(OverlayDraw { volume, params })
    });

    // Draws the current state; runs in an animation frame, so it reads
    // everything untracked.
    let draw_now: SendWrapper<Rc<dyn Fn()>> = {
        let renderer = renderer.clone();
        SendWrapper::new(Rc::new(move || {
            let Some(Some(volume)) = uploaded.try_get_untracked() else {
                return;
            };
            let (w, h) = size.get_untracked();
            if w == 0 || h == 0 {
                return;
            }
            let Some(Some(st)) = state.try_get_untracked() else {
                return;
            };
            let fsize = (f64::from(w), f64::from(h));
            let v = &volume.volume;
            let test_scene = scene.try_get_untracked().flatten();
            let camera = match test_scene.as_ref().and_then(|s| s.camera) {
                // The test scene's camera (`?debug=1`): drawn as it is, the
                // state keeps its own.
                Some(debug_camera) => debug_camera.camera(fsize),
                None => {
                    // The first camera, or the fit of a new canvas size: the
                    // state changes, its memo draws again.
                    let give = |camera: Camera3D| {
                        state.update(|s| {
                            if let Some(s) = s.as_mut() {
                                s.camera = Some(camera);
                            }
                        });
                    };
                    if st.bev.is_some() {
                        // A beam's-eye view: the camera from its source (once
                        // its target is known), framing kept from one beam or
                        // point to the next; fitted to the field.
                        let Some(target) = bev_target.try_get_untracked().flatten() else {
                            return;
                        };
                        let Some(mut camera) = st.camera.filter(|c| is_bev_of(c, &target.frame))
                        else {
                            give(bev_camera(
                                st.camera.as_ref(),
                                &target.frame,
                                target.half_mm,
                                fsize,
                            ));
                            return;
                        };
                        if refit_bev(&mut camera, target.half_mm, fsize) {
                            give(camera);
                            return;
                        }
                        camera
                    } else {
                        // Never a perspective camera out of a beam's-eye view.
                        let Some(mut camera) = st.camera.filter(|c| c.eye.is_none()) else {
                            give(Camera3D::view(View::Anterior, v, fsize));
                            return;
                        };
                        if refit(&mut camera, v, fsize) {
                            give(camera);
                            return;
                        }
                        camera
                    }
                }
            };
            let fast = interactive.get_untracked();
            let params = st.params(&volume, fast);
            let overlay = overlay_draw.try_get_untracked().flatten();
            // The surfaces, once their masks are on the GPU.
            let surfaces = surface_draw.try_get_untracked().flatten();
            let uniforms = surfaces.as_ref().map(|d| {
                let grids: Vec<MaskGrid> = d.given.masks.iter().map(|m| m.grid).collect();
                surface_uniforms(&d.objects, &grids)
            });
            let start = now_ms();
            let mut slot = renderer.borrow_mut();
            let Some(r) = slot.as_mut() else {
                return;
            };
            // Drawn with its surfaces only on complete textures of their grids,
            // an object shown.
            let surfaces_drawn = uniforms.as_ref().is_some_and(|u| r.surfaces_drawable(u));
            let overlay_params = overlay.as_ref().map(|o| &o.params);
            if let Err(e) = r.draw(
                &camera,
                &params,
                overlay_params,
                uniforms.as_ref(),
                (w, h),
                fast,
            ) {
                error.set(Some(e));
                return;
            }
            // Drawn with its overlay only if its texture is complete and its
            // table went up (a refused table stops the overlay, not the CT).
            let overlay_drawn = overlay.is_some() && r.overlay_ready();
            let scene_drawn = test_scene.as_ref().is_some_and(|s| {
                let masks_drawn = surfaces_drawn
                    && surfaces.as_ref().is_some_and(|d| {
                        d.given.source == MaskSource::Debug && Arc::ptr_eq(&d.given.masks, &s.masks)
                    });
                (s.objects.is_empty() || masks_drawn) && (s.levels.is_empty() || overlay_drawn)
            });
            if let Some(e) = r.overlay_error()
                && overlay_error.with_untracked(|x| x.as_deref() != Some(e))
            {
                overlay_error.set(Some(e.to_owned()));
            }
            if debug {
                // The GPU's time too: what `data-draw-ms` reports.
                r.finish();
                draw_ms.set(now_ms() - start);
            }
            if !fast {
                // What a double-click picks with, and the debug hooks compare
                // the image with: the overlay and the surfaces in it.
                last_full.set_value(Some(LastDraw {
                    volume: volume.clone(),
                    camera,
                    params,
                    size: (w, h),
                    overlay: overlay.clone().filter(|_| overlay_drawn),
                    surfaces: surfaces.clone().filter(|_| surfaces_drawn),
                }));
                drawn.set(Some(Drawn {
                    state: st,
                    size: (w, h),
                    overlay,
                    overlay_drawn,
                    surfaces,
                    surfaces_drawn,
                    scene: test_scene,
                    scene_drawn,
                }));
                draws.update(|n| *n += 1);
            }
        }))
    };

    // Whenever what the drawing uses changes: at most one draw per frame.
    // The overlay's part is the memo of what it draws (its uploaded volume
    // and parameters), the surfaces' the memo of theirs (masks on the GPU by
    // identity and version, objects): dragging the PET's or the wash's
    // window, the surfaces' opacity, an eye, a level, redraws, it rebuilds
    // nothing.
    let draw_key = Memo::new(move |_| {
        (
            state.get(),
            size.get(),
            interactive.get(),
            uploaded.with(|u| u.as_ref().map(|v| Arc::as_ptr(v) as usize)),
            overlay_draw.get(),
            scene.get(),
            surface_draw.get(),
            // Another beam or point: its camera.
            in_bev.get().then(|| bev_target.get()).flatten(),
        )
    });
    let frame_requested = StoredValue::new(false);
    Effect::new(move |_| {
        // Read, not only tracked: a memo nobody reads is never computed,
        // so it would never hear of its own sources.
        draw_key.with(|_| ());
        if frame_requested.get_value() {
            return;
        }
        frame_requested.set_value(true);
        let draw_now = draw_now.clone();
        request_animation_frame(move || {
            // `None` once the cell is gone.
            if frame_requested
                .try_update_value(|requested| *requested = false)
                .is_some()
            {
                draw_now();
            }
        });
    });

    // Every texel of the masks wanted is on the GPU (none wanted, or refused:
    // nothing to wait for).
    let masks_settled = Memo::new(move |_| {
        masks_error.with(Option::is_some)
            || wanted_masks.with(|w| {
                w.as_ref()
                    .is_none_or(|w| masks_uploaded.with(|u| u.as_ref() == Some(w)))
            })
    });
    // The full-quality image of the current state (overlay, surfaces of the
    // current version) is on screen.
    let shows_state = Memo::new(move |_| {
        // In a beam's-eye view, its camera is that of its current beam and
        // point (another one comes at the next drawing).
        let bev_camera_set = state.with(|st| {
            st.as_ref().is_none_or(|st| {
                st.bev.is_none()
                    || bev_target.with(|t| {
                        t.as_ref()
                            .zip(st.camera.as_ref())
                            .is_some_and(|(t, c)| is_bev_of(c, &t.frame))
                    })
            })
        });
        uploaded.with(Option::is_some)
            && bev_camera_set
            && !interactive.get()
            && masks_settled.get()
            && drawn.with(|d| {
                d.as_ref().is_some_and(|d| {
                    d.size == size.get()
                        && state.with(|st| st.as_ref() == Some(&d.state))
                        && overlay_draw.with(|o| *o == d.overlay)
                        && surface_draw.with(|s| *s == d.surfaces)
                        && scene.with(|s| *s == d.scene)
                })
            })
    });
    // … and holds the CT's surfaces of the current version, none being built
    // nor due (`SurfaceSceneState::pending`: a build waiting for its calm, a
    // stroke over not yet taken in) (`data-vrt-surfaces-ready`; without
    // masks, the image of the state).
    let surfaces_ready = Memo::new(move |_| {
        shows_state.get()
            && surface_scene.with(|s| {
                s.as_ref()
                    .is_none_or(|s| s.building.is_none() && !s.pending)
            })
            && wanted_masks.with(|w| match w {
                None => true,
                Some(w) => drawn.with(|d| {
                    d.as_ref()
                        .and_then(|d| d.surfaces.as_ref())
                        .is_some_and(|s| s.given == *w)
                }),
            })
    });
    // … and holds the PET, or the dose.
    let pet_shown = Memo::new(move |_| {
        shows_state.get() && drawn.with(|d| d.as_ref().is_some_and(|d| d.shows_overlay(false)))
    });
    let dose_shown = Memo::new(move |_| {
        shows_state.get() && drawn.with(|d| d.as_ref().is_some_and(|d| d.shows_overlay(true)))
    });

    // What the cell shows of its PET (window in the unit shown, facts for
    // the unit) and of its dose (reference, wash window in the unit shown),
    // shared with the « TEP » and « Dose » tabs; the cell shows a CT, so the
    // view state given (that of a PET or a dose shown alone) is never read.
    let stack = {
        let store = store.clone();
        Signal::derive(move || store.stack().and_then(Result::ok))
    };
    let PetControls {
        fusion,
        facts: pet_facts,
        window: pet_window,
        ..
    } = PetControls::new(stack, pet, pet_volume, RwSignal::new(ViewState::default()));
    let DoseControls {
        reference: dose_reference,
        window: dose_window,
        ..
    } = DoseControls::new(
        stack,
        dose,
        dose_overlay.into(),
        RwSignal::new(ViewState::default()),
    );
    // The dose drawn as a wash (a MIP), or as isosurfaces.
    let dose_style = Memo::new(move |_| {
        dose.with(|d| d.as_ref().map(|d| d.style))
            .filter(|_| dose_fused.get())
    });

    {
        let renderer = renderer.clone();
        on_cleanup(move || {
            observer.try_with_value(|o| {
                if let Some(o) = o {
                    o.0.disconnect();
                }
            });
            if let Some(Some(handle)) = settle.try_get_value() {
                handle.clear();
            }
            // Textures, target and program freed with the cell.
            drop(renderer.borrow_mut().take());
        });
    }

    // Interaction: fast images while it lasts and `SETTLE_MS` after.
    let busy = move || {
        if let Some(handle) = settle.get_value() {
            handle.clear();
            settle.set_value(None);
        }
        if !interactive.get_untracked() {
            interactive.set(true);
        }
    };
    let settle_later = move || {
        if let Some(handle) = settle.get_value() {
            handle.clear();
        }
        let handle = set_timeout_with_handle(
            move || {
                settle.try_set_value(None);
                interactive.try_set(false);
            },
            Duration::from_millis(SETTLE_MS),
        )
        .ok();
        settle.set_value(handle);
    };
    // A key turned the view (the workspace applied it to the state): fast
    // images until `SETTLE_MS` after the last one.
    Effect::new(move |seen: Option<u64>| {
        let n = turns.get();
        if seen.is_some_and(|seen| seen != n) {
            busy();
            settle_later();
        }
        n
    });

    let drag = StoredValue::new(None::<(DragKind, (f64, f64))>);
    let mouse_down = move |ev: PointerEvent| {
        ev.prevent_default();
        if let Some(canvas) = canvas_ref.get_untracked() {
            let _ = canvas.set_pointer_capture(ev.pointer_id());
        }
        // Shift + right drag, or Ctrl + Shift + left drag: the PET's window,
        // or the dose wash's (without either, what they did before).
        let overlay_drag = ev.shift_key()
            && (ev.button() == 2 || (ev.button() == 0 && ev.ctrl_key()))
            && (fusion.with_untracked(Option::is_some)
                || dose_style.get_untracked() == Some(DoseStyle::Wash));
        let kind = match ev.button() {
            _ if overlay_drag => DragKind::OverlayWindow,
            1 => DragKind::Pan,
            2 => DragKind::Transfer,
            _ if ev.shift_key() => DragKind::Pan,
            _ if ev.ctrl_key() => DragKind::Transfer,
            // The eye stays at the source: a beam's-eye view pans.
            _ if in_bev.get_untracked() => DragKind::Pan,
            _ => DragKind::Rotate,
        };
        drag.set_value(Some((
            kind,
            (f64::from(ev.client_x()), f64::from(ev.client_y())),
        )));
    };
    // Drag to `position` (client CSS pixels for a mouse, the canvas' for a finger).
    let drag_to = move |position: (f64, f64)| {
        let Some((kind, last)) = drag.get_value() else {
            return;
        };
        let (dx, dy) = (position.0 - last.0, position.1 - last.1);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        drag.set_value(Some((kind, position)));
        busy();
        if kind == DragKind::OverlayWindow {
            // As Shift + W/L in 2D: CSS pixels; the PET's window in modality
            // values, the wash's in % of the dose's reference.
            match fusion.get_untracked() {
                Some((d, volume)) => {
                    if let Some(v) = volume.ready() {
                        let window = window_after_drag(fusion_window(&d, v), (dx, dy));
                        pet.update(|p| {
                            if let Some(p) = p {
                                p.window = Some(window);
                            }
                        });
                    }
                }
                None if dose_style.get_untracked() == Some(DoseStyle::Wash) => {
                    dose.update(|d| {
                        if let Some(d) = d {
                            d.window_pct = Some(wash_window_after_drag(d, (dx, dy)));
                        }
                    });
                }
                None => {}
            }
            return;
        }
        let dpr = device_pixel_ratio();
        let (w, h) = size.get_untracked();
        let view = (f64::from(w), f64::from(h));
        // An MR's window and shift are relative to its reference intensity,
        // known as soon as its volume is built (before its upload ends).
        let reference = ready.with_untracked(|r| r.as_ref().and_then(|r| r.0.reference));
        state.update(|s| {
            let Some(s) = s.as_mut() else {
                return;
            };
            match kind {
                DragKind::Transfer => s.apply_tf_drag(dx, dy, reference),
                DragKind::Rotate if w > 0 && h > 0 => {
                    if let Some(c) = s.camera.as_mut() {
                        c.rotate(dx * dpr, dy * dpr, view);
                    }
                }
                DragKind::Pan => {
                    if let Some(c) = s.camera.as_mut() {
                        c.pan(dx * dpr, dy * dpr);
                    }
                }
                DragKind::Rotate | DragKind::OverlayWindow => {}
            }
        });
    };
    let release = move || {
        if drag.get_value().is_none() {
            return false;
        }
        drag.set_value(None);
        if interactive.get_untracked() {
            settle_later();
        }
        true
    };
    let mouse_up = move |ev: PointerEvent| {
        if release()
            && let Some(canvas) = canvas_ref.get_untracked()
        {
            let _ = canvas.release_pointer_capture(ev.pointer_id());
        }
    };
    let on_wheel = move |ev: WheelEvent| {
        ev.prevent_default();
        if ev.delta_y() == 0.0 {
            return;
        }
        let dpr = device_pixel_ratio();
        let (w, h) = size.get_untracked();
        if w == 0 || h == 0 {
            return;
        }
        let at = pointer_offset(&ev);
        let factor = WHEEL_ZOOM.powf((-ev.delta_y() / 100.0).clamp(-5.0, 5.0));
        busy();
        state.update(|s| {
            if let Some(c) = s.as_mut().and_then(|s| s.camera.as_mut()) {
                c.zoom_at(
                    factor,
                    (at.0 * dpr, at.1 * dpr),
                    (f64::from(w), f64::from(h)),
                );
            }
        });
        settle_later();
    };
    // Double-click: the crosshair on the surface under the pointer.
    let pick_at = move |at: (f64, f64)| {
        let Some(volume) = uploaded.get_untracked() else {
            return;
        };
        let Some(st) = state.get_untracked() else {
            return;
        };
        let (w, h) = size.get_untracked();
        // The camera the image is drawn with: the test scene's (`?debug=1`),
        // else the state's.
        let test_camera = scene.with_untracked(|s| s.as_ref().and_then(|s| s.camera));
        let camera = match (test_camera, st.camera) {
            (Some(debug_camera), _) => debug_camera.camera((f64::from(w), f64::from(h))),
            (None, Some(camera)) => camera,
            (None, None) => return,
        };
        let dpr = device_pixel_ratio();
        let params = st.params(&volume, false);
        // With the overlay (a focus in « MIP », a dose's maximum or shells)
        // and the surfaces (the entry of a structure or a segment) of the
        // last full-quality image.
        let last = last_full.get_value();
        let scene = last.as_ref().map(LastDraw::scene).unwrap_or_default();
        match pick_scene(
            &volume.volume,
            &scene,
            &camera,
            &params,
            (w, h),
            (at.0 * dpr, at.1 * dpr),
        ) {
            Some(pick) => {
                let (attr, key, name) = match &last {
                    Some(last) => last.picked(&pick),
                    None => (hit_attr(pick.hit, None, &[]), None, None),
                };
                picked.set(Some((attr, name, key.clone())));
                on_pick.run((pick.point, key));
            }
            // Nothing under the pointer: nothing said picked.
            None => {
                if picked.with_untracked(Option::is_some) {
                    picked.set(None);
                }
            }
        }
    };
    let on_double_click = move |ev: web_sys::MouseEvent| {
        ev.prevent_default();
        pick_at(pointer_offset(&ev));
    };
    // Fingers (`crate::touch`): one turns the view (pans it in a beam's-eye
    // view), two pinch and pan, a double tap picks as a double click.
    let touches = StoredValue::new(TouchTracker::new(TouchConfig::default()));
    let on_gestures = move |gestures: Vec<Gesture>| {
        for gesture in gestures {
            match gesture {
                Gesture::Start { at } => {
                    let kind = if in_bev.get_untracked() {
                        DragKind::Pan
                    } else {
                        DragKind::Rotate
                    };
                    drag.set_value(Some((kind, at)));
                }
                Gesture::Move { at } => drag_to(at),
                Gesture::End { .. } => {
                    release();
                }
                Gesture::Tap { at, double } => {
                    if double {
                        pick_at(at);
                    }
                }
                Gesture::Transform {
                    center,
                    factor,
                    pan,
                } => {
                    let dpr = device_pixel_ratio();
                    let (w, h) = size.get_untracked();
                    if w == 0 || h == 0 {
                        continue;
                    }
                    busy();
                    state.update(|s| {
                        if let Some(c) = s.as_mut().and_then(|s| s.camera.as_mut()) {
                            c.zoom_at(
                                factor,
                                (center.0 * dpr, center.1 * dpr),
                                (f64::from(w), f64::from(h)),
                            );
                            c.pan(pan.0 * dpr, pan.1 * dpr);
                        }
                    });
                    settle_later();
                }
                Gesture::Scroll(_) => {}
            }
        }
    };
    let on_pointer_down = move |ev: PointerEvent| {
        if ev.pointer_type() != "touch" {
            mouse_down(ev);
            return;
        }
        ev.prevent_default();
        if let Some(canvas) = canvas_ref.get_untracked() {
            let _ = canvas.set_pointer_capture(ev.pointer_id());
        }
        let mut out = Vec::new();
        let offset = pointer_offset(&ev);
        touches.update_value(|t| out = t.down(ev.pointer_id(), offset, now_ms()));
        on_gestures(out);
    };
    let on_pointer_move = move |ev: PointerEvent| {
        if ev.pointer_type() == "touch" {
            let mut out = Vec::new();
            let offset = pointer_offset(&ev);
            touches.update_value(|t| out = t.moved(ev.pointer_id(), offset, now_ms()));
            on_gestures(out);
            return;
        }
        drag_to((f64::from(ev.client_x()), f64::from(ev.client_y())));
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
        mouse_up(ev);
    };

    // The name of a picked object goes with it: once it is no longer drawn
    // (its eye, `F` or the switch, the opacity at 0, left out, gone).
    let surfaces_on = Memo::new(move |_| {
        state.with(|s| {
            s.as_ref()
                .is_some_and(|s| s.surfaces_visible && s.surface_opacity > 0.0)
        })
    });
    Effect::new(move |_| {
        let Some(key) = picked.with(|p| p.as_ref().and_then(|(_, _, key)| key.clone())) else {
            return;
        };
        let drawn =
            surfaces_on.get() && surface_scene.with(|s| s.as_ref().is_some_and(|s| s.draws(&key)));
        if !drawn {
            picked.set(None);
        }
    });

    // A standard view: the camera turned (out of a beam's-eye view first,
    // `VrtState::show_view`), or the first one; a fast image first, the full
    // one `SETTLE_MS` later.
    let show_view = move |view: View| {
        let volume = uploaded.get_untracked();
        let (w, h) = size.get_untracked();
        busy();
        state.update(|s| {
            let Some(s) = s.as_mut() else {
                return;
            };
            s.show_view(view);
            if s.camera.is_none()
                && let Some(v) = volume
                && w > 0
                && h > 0
            {
                s.camera = Some(Camera3D::view(
                    view,
                    &v.volume,
                    (f64::from(w), f64::from(h)),
                ));
            }
        });
        settle_later();
    };

    let labels = Memo::new(move |_| {
        state
            .with(|s| s.as_ref().and_then(|s| s.camera))
            .map(|c| orientation_labels(&c))
            .unwrap_or_default()
    });
    let marker = move |testid: &'static str, class: &'static str, i: usize| {
        view! {
            <div class=format!("orientation {class}") data-testid=testid>
                {move || labels.get()[i].clone()}
            </div>
        }
    };
    let preset_id = Memo::new(move |_| {
        state.with(|s| s.as_ref().map_or(crate::vrt::DEFAULT_PRESET, |s| s.preset))
    });
    let series_number = {
        let store = store.clone();
        Memo::new(move |_| {
            store.stack().and_then(Result::ok).and_then(|stack| {
                stack
                    .instances
                    .first()?
                    .raw
                    .i32(dicom_dictionary_std::tags::SERIES_NUMBER)
                    .map(|n| n.to_string())
            })
        })
    };

    // Test attributes, set on the node (an element of the view macro takes
    // at most 26 attributes).
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        let camera = state.with(|s| s.as_ref().and_then(|s| s.camera));
        let (w, h) = size.get();
        let css = canvas_ref
            .get()
            .map_or((0, 0), |c| (c.client_width(), c.client_height()));
        let camera_json = camera
            .map(|c| {
                let mut json = serde_json::json!({
                    "target": [c.target.x, c.target.y, c.target.z],
                    "rotation": c.rotation.map(|r| [r.x, r.y, r.z]),
                    "scale": c.scale,
                    "fit": c.fit,
                    "size": [w, h],
                    "css": [css.0, css.1],
                });
                // The eye of a beam's-eye view only: the orthographic JSON
                // is that of before.
                if let Some(eye) = c.eye {
                    json["eye"] = serde_json::json!([eye.x, eye.y, eye.z]);
                }
                json.to_string()
            })
            .unwrap_or_default();
        let id = preset_id.get();
        let mode = oxideviewer_core::vrt::preset(id).map_or("", |p| mode_key(p.mode));
        let reduction = ready
            .with(|r| {
                r.as_ref().map(|r| {
                    r.0.reduction
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",")
                })
            })
            .unwrap_or_default();
        let reference = ready
            .with(|r| r.as_ref().and_then(|r| r.0.reference))
            .map(|h| h.to_string())
            .unwrap_or_default();
        let attributes = [
            ("data-vrt-ready", shows_state.get().to_string()),
            ("data-vrt-draws", draws.get().to_string()),
            ("data-vrt-preset", id.to_owned()),
            ("data-vrt-mode", mode.to_owned()),
            ("data-vrt-modality", modality_key(modality.get()).to_owned()),
            ("data-vrt-reference", reference),
            ("data-vrt-reduction", reduction),
            ("data-vrt-camera", camera_json),
            ("data-vrt-labels", labels.get().join(",")),
            (
                "data-series-number",
                series_number.get().unwrap_or_default(),
            ),
        ];
        for (name, value) in attributes {
            let _ = node.set_attribute(name, &value);
        }
        if debug {
            let _ = node.set_attribute("data-draw-ms", &format!("{:.3}", draw_ms.get()));
            // The full image of the test scene is shown (masks and PET drawn).
            let scene_shown =
                shows_state.get() && drawn.with(|d| d.as_ref().is_some_and(|d| d.scene_drawn));
            let _ = node.set_attribute("data-vrt-debug-scene", &scene_shown.to_string());
            match masks_error.get() {
                Some(e) => _ = node.set_attribute("data-vrt-debug-scene-error", &e),
                None => _ = node.remove_attribute("data-vrt-debug-scene-error"),
            }
        }
    });

    // The beam's-eye view's attributes, absent out of it (on the node, as the
    // others): the beam looked from (name, plan SOP, number), its point and,
    // for an ion beam with layers, its energy layer (from 0).
    let bev_shown = Memo::new(move |_| in_bev.get().then(|| bev_target.get()).flatten());
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        let Some(t) = bev_shown.get() else {
            for name in BEV_ATTRIBUTES {
                let _ = node.remove_attribute(name);
            }
            return;
        };
        let attributes = [
            ("data-vrt-bev", t.name.clone()),
            ("data-vrt-bev-plan", t.plan.clone()),
            (
                "data-vrt-bev-beam",
                t.number.map(|n| n.to_string()).unwrap_or_default(),
            ),
            ("data-vrt-bev-point", t.point.to_string()),
        ];
        for (name, value) in attributes {
            let _ = node.set_attribute(name, &value);
        }
        match &t.ion {
            Some(ion) => {
                let _ = node.set_attribute("data-vrt-bev-layer", &ion.layer.to_string());
            }
            None => {
                let _ = node.remove_attribute("data-vrt-bev-layer");
            }
        }
    });

    // The PET's attributes, absent without a PET (on the node, as the others).
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        let Some(d) = pet.get().filter(|d| d.mode == PetMode::Fusion) else {
            for name in PET_ATTRIBUTES {
                let _ = node.remove_attribute(name);
            }
            return;
        };
        let volume = pet_volume.with(|v| v.as_ref().and_then(|s| s.ready().cloned()));
        let (render, threshold) = state.with(|s| {
            let Some(s) = s.as_ref() else {
                return (String::new(), String::new());
            };
            let threshold = volume
                .as_ref()
                .map(|v| scale_attr(v.scale.to_display(pet_threshold(&d, v, s))))
                .unwrap_or_default();
            (render_key(s.pet_render).to_owned(), threshold)
        });
        let window = pet_window
            .get()
            .map(|(lo, hi)| format!("{},{}", scale_attr(lo), scale_attr(hi)))
            .unwrap_or_default();
        let reduction = overlay_factors
            .get()
            .map(|f| f.map(|n| n.to_string()).join(","))
            .unwrap_or_default();
        let attributes = [
            ("data-vrt-pet", d.pet_series.clone()),
            ("data-vrt-pet-ready", pet_shown.get().to_string()),
            ("data-vrt-pet-render", render),
            ("data-vrt-pet-visible", d.visible.to_string()),
            ("data-vrt-pet-window", window),
            ("data-vrt-pet-threshold", threshold),
            ("data-vrt-pet-reduction", reduction),
        ];
        for (name, value) in attributes {
            let _ = node.set_attribute(name, &value);
        }
    });

    // The dose's attributes, absent without a dose drawn in the cell (on the
    // node, as the others): its render (the 2D's style), the levels of its
    // shells (Gy, once its reference is known; none for a wash), its wash
    // window in the unit shown.
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        let Some(d) = dose.get().filter(|_| dose_fused.get()) else {
            for name in DOSE_ATTRIBUTES {
                let _ = node.remove_attribute(name);
            }
            return;
        };
        let levels = match (d.style, dose_reference.get()) {
            (DoseStyle::Lines, Some(r)) => isosurface_levels(&d, r.gy)
                .into_iter()
                .map(|(_, gy)| dose_attr(gy))
                .collect::<Vec<_>>()
                .join(","),
            _ => String::new(),
        };
        let window = dose_window
            .get()
            .map(|(lo, hi)| format!("{},{}", dose_attr(lo), dose_attr(hi)))
            .unwrap_or_default();
        let attributes = [
            ("data-vrt-dose", d.dose_series.clone()),
            ("data-vrt-dose-ready", dose_shown.get().to_string()),
            ("data-vrt-dose-render", dose_render_key(d.style).to_owned()),
            ("data-vrt-dose-levels", levels),
            ("data-vrt-dose-window", window),
            ("data-vrt-dose-visible", d.visible.to_string()),
        ];
        for (name, value) in attributes {
            let _ = node.set_attribute(name, &value);
        }
    });

    // The surfaces' attributes (on the node, as the others): what the cell
    // draws of the CT's surfaces, from a memo of their part of the state —
    // turning the view sets none of them again.
    let surface_attributes = Memo::new(move |_| {
        let sets: Vec<String> =
            structure_sets.with(|v| v.iter().map(|s| s.sop_uid.clone()).collect());
        let (opacity, visible) = state.with(|s| {
            s.as_ref().map_or((DEFAULT_SURFACE_OPACITY, true), |s| {
                (s.surface_opacity, s.surfaces_visible)
            })
        });
        let shown = surface_scene.with(|scene| {
            let Some(scene) = scene.as_ref() else {
                return [
                    "0".to_owned(),
                    String::new(),
                    String::new(),
                    "0".to_owned(),
                    "0".to_owned(),
                    "0".to_owned(),
                    String::new(),
                ];
            };
            let drawn = state
                .with(|st| {
                    st.as_ref().map(|st| {
                        surface_objects(&scene.candidates, &scene.keys, &scene.plan, st)
                            .iter()
                            .filter(|o| o.alpha > 0.0)
                            .count()
                    })
                })
                .unwrap_or(0);
            let planned: Vec<SurfaceKey> = object_keys(&scene.keys, &scene.plan)
                .into_iter()
                .flatten()
                .collect();
            let keys: Vec<String> = planned.iter().map(|k| k.attr(&sets)).collect();
            let names = key_names(&scene.candidates, &planned);
            [
                drawn.to_string(),
                keys.join(","),
                names.join("|"),
                scene.version.to_string(),
                scene.builds.to_string(),
                (scene.dropped + scene.unplaced).to_string(),
                scene.plan.grids_attr(),
            ]
        });
        let [drawn, keys, names, version, builds, dropped, grids] = shown;
        vec![
            ("data-vrt-surfaces", drawn),
            ("data-vrt-surface-keys", keys),
            ("data-vrt-surface-names", names),
            ("data-vrt-surfaces-ready", surfaces_ready.get().to_string()),
            ("data-vrt-surfaces-version", version),
            ("data-vrt-surfaces-builds", builds),
            ("data-vrt-surfaces-dropped", dropped),
            ("data-vrt-mask-grids", grids),
            ("data-vrt-surface-opacity", format!("{opacity:.2}")),
            ("data-vrt-surfaces-visible", visible.to_string()),
        ]
    });
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        surface_attributes.with(|attributes| {
            for (name, value) in attributes {
                let _ = node.set_attribute(name, value);
            }
        });
        let marks = marks_drawn.get();
        let _ = node.set_attribute("data-vrt-marks", &marks.rt.to_string());
        let _ = node.set_attribute("data-vrt-beams", &marks.beams.to_string());
        match picked.get() {
            Some((attr, name, _)) => {
                let _ = node.set_attribute("data-vrt-picked", &attr);
                match name {
                    Some(name) => _ = node.set_attribute("data-vrt-picked-name", &name),
                    None => _ = node.remove_attribute("data-vrt-picked-name"),
                }
            }
            None => {
                let _ = node.remove_attribute("data-vrt-picked");
                let _ = node.remove_attribute("data-vrt-picked-name");
            }
        }
        if debug {
            match update_ms.get() {
                Some(ms) => {
                    _ = node.set_attribute("data-vrt-surfaces-update-ms", &format!("{ms:.1}"))
                }
                None => _ = node.remove_attribute("data-vrt-surfaces-update-ms"),
            }
        }
    });

    // `?debug=1`: the time from the end of a stroke on the CT (`settled` of
    // one of its layers moved) to the upload of the last mask slice it
    // changed (the masks of a later version complete on the GPU).
    if debug {
        let layers_store = store.clone();
        Effect::new(move |seen: Option<Vec<(u32, u64)>>| {
            let marks: Vec<(u32, u64)> = layers_store
                .segmentations()
                .iter()
                .map(|seg| (seg.id(), seg.settled()))
                .collect();
            if seen.is_some_and(|seen| seen != marks) {
                let version = surface_scene.with_untracked(|s| s.as_ref().map_or(0, |s| s.version));
                stroke_end.set_value(Some((now_ms(), version)));
            }
            marks
        });
        Effect::new(move |_| {
            let Some(MaskSource::Scene { version, .. }) =
                masks_uploaded.with(|u| u.as_ref().map(|u| u.source))
            else {
                return;
            };
            if let Some((at, before)) = stroke_end.get_value()
                && version > before
            {
                stroke_end.set_value(None);
                update_ms.set(Some(now_ms() - at));
            }
        });
    }

    // Preset menu: the current preset, and the list it opens.
    let presets_open = RwSignal::new(false);
    let all_presets = Memo::new(move |_| menu_presets(modality.get()));
    let preset_items = move || {
        all_presets.with(|list| {
            list.iter()
                .map(|p| {
                    let id = p.id;
                    let background = swatch(p);
                    view! {
                        <button
                            type="button"
                            class="vrt-preset-item"
                            class:active=move || preset_id.get() == id
                            aria-pressed=move || (preset_id.get() == id).to_string()
                            data-testid=format!("vrt-preset-{id}")
                            on:click=move |_| {
                                state.update(|s| {
                                    if let Some(s) = s.as_mut() {
                                        s.select_preset(id);
                                    }
                                });
                                presets_open.set(false);
                            }
                        >
                            <span class="vrt-swatch" style=format!("background: {background}")></span>
                            <span>{move || preset_label(id)}</span>
                        </button>
                    }
                })
                .collect_view()
        })
    };
    let current_swatch = move || {
        let id = preset_id.get();
        all_presets.with(|list| {
            list.iter()
                .find(|p| p.id == id)
                .map(swatch)
                .unwrap_or_default()
        })
    };

    let loading = move || -> Option<(f64, String)> {
        if error.with(Option::is_some) || refusal.with(Option::is_some) {
            return None;
        }
        if let Some((done, total)) = upload.get() {
            let ratio = if total > 0 {
                done as f64 / total as f64
            } else {
                0.0
            };
            let text = trf(
                "Préparation de la 3D… {p} %",
                &[("p", format!("{:.0}", ratio * 100.0))],
            );
            return Some((ratio, text));
        }
        match volume.get() {
            None => Some((0.0, tr("Chargement du volume…").to_owned())),
            Some(OverlayVolumeState::Loading { loaded, total }) => {
                let ratio = if total > 0 {
                    loaded as f64 / total as f64
                } else {
                    0.0
                };
                let text = trf(
                    "Chargement du volume : {n} / {total} images",
                    &[("n", loaded.to_string()), ("total", total.to_string())],
                );
                Some((ratio, text))
            }
            _ => None,
        }
    };
    // The volume being built or uploaded: the moving logo of the corner.
    crate::activity::watch(crate::activity::Activity::Computing, move || {
        loading().is_some()
    });
    let failure = move || {
        if let Some(refusal) = refusal.get() {
            return Some(refusal.message());
        }
        error
            .get()
            .or_else(|| {
                volume.with(|v| match v {
                    Some(OverlayVolumeState::Failed(e)) => Some(e.clone()),
                    _ => None,
                })
            })
            .map(|e| trf("3D indisponible : {e}", &[("e", e)]))
    };
    let reduced = move || {
        ready
            .get()
            .and_then(|ReadyVolume(v)| reduced_text(&v))
            .map(|text| view! { <div class="vrt-reduced" data-testid="vrt-reduced">{text}</div> })
    };
    // The surfaces: built, then uploaded; reduced; some left out; refused.
    let surfaces_loading = move || -> Option<(f64, String)> {
        if error.with(Option::is_some) || masks_error.with(Option::is_some) {
            return None;
        }
        let ratio = |(done, total): (usize, usize)| {
            if total > 0 {
                (done as f64 / total as f64).min(1.0)
            } else {
                0.0
            }
        };
        let percent = |r: f64| format!("{:.0}", r * 100.0);
        if let Some(progress) = surface_scene.with(|s| s.as_ref().and_then(|s| s.building)) {
            let r = ratio(progress);
            return Some((r, trf("Surfaces : préparation {p} %", &[("p", percent(r))])));
        }
        let progress = masks_upload.get()?;
        let r = ratio(progress);
        Some((
            r,
            trf("Préparation des surfaces… {p} %", &[("p", percent(r))]),
        ))
    };
    crate::activity::watch(crate::activity::Activity::Computing, move || {
        surfaces_loading().is_some()
    });
    let surfaces_reduced = move || {
        surface_scene
            .with(|s| {
                s.as_ref().and_then(|s| {
                    reduced_surfaces_text(&s.plan, &key_names(&s.candidates, &s.keys))
                })
            })
            .map(|text| view! { <div class="vrt-reduced" data-testid="vrt-surfaces-reduced">{text}</div> })
    };
    let surfaces_dropped = move || {
        surface_scene
            .with(|s| s.as_ref().and_then(|s| dropped_text(s.dropped, s.unplaced)))
            .map(|text| view! { <div class="vrt-reduced" data-testid="vrt-surfaces-dropped">{text}</div> })
    };
    let surfaces_failure = move || {
        masks_error
            .get()
            .map(|e| trf("Surfaces indisponibles : {e}", &[("e", e)]))
    };
    let picked_text = move || {
        picked
            .get()
            .and_then(|(_, name, _)| name)
            .map(|name| trf("Pointé : {name}", &[("name", name)]))
    };
    // The PET or the dose: uploaded below its resolution, still loading, or
    // failed.
    let pet_reduced = move || {
        let factors = overlay_factors.get()?;
        overlay_ready
            .with(|r| match r {
                Some(ReadyOverlay::Pet(v)) => pet_reduced_text(&v.volume, factors),
                _ => None,
            })
            .map(|text| view! { <div class="vrt-pet-reduced" data-testid="vrt-pet-reduced">{text}</div> })
    };
    let pet_loading_now = move || {
        if error.with(Option::is_some) || overlay_error.with(Option::is_some) || !pet_fused.get() {
            return None;
        }
        let upload = overlay_upload.get();
        pet_volume.with(|v| pet_loading(v.as_ref(), upload))
    };
    let pet_failure = move || {
        if !pet_fused.get() {
            return None;
        }
        overlay_error
            .get()
            .or_else(|| {
                pet_volume.with(|v| match v {
                    Some(OverlayVolumeState::Failed(e)) => Some(e.clone()),
                    _ => None,
                })
            })
            .map(|e| trf("TEP indisponible : {e}", &[("e", e)]))
    };
    let dose_reduced = move || {
        let factors = overlay_factors.get()?;
        overlay_ready
            .with(|r| match r {
                Some(ReadyOverlay::Dose(v)) => dose_reduced_text(&v.volume, factors),
                _ => None,
            })
            .map(|text| view! { <div class="vrt-pet-reduced" data-testid="vrt-dose-reduced">{text}</div> })
    };
    let dose_loading_now = move || {
        if error.with(Option::is_some) || overlay_error.with(Option::is_some) || !dose_fused.get() {
            return None;
        }
        let upload = overlay_upload.get();
        dose_overlay.with(|o| dose_loading(o.as_ref().map(|o| &o.state), upload))
    };
    let dose_failure = move || {
        if !dose_fused.get() {
            return None;
        }
        overlay_error
            .get()
            .or_else(|| {
                dose_overlay.with(|o| match o.as_ref().map(|o| &o.state) {
                    Some(DoseVolumeState::Failed(e)) => Some(e.clone()),
                    _ => None,
                })
            })
            .map(|e| trf("Dose indisponible : {e}", &[("e", e)]))
    };
    // The visible levels beyond the 8 shells, said (never a silent removal).
    let dose_levels_dropped = move || {
        if dose_style.get() != Some(DoseStyle::Lines) {
            return None;
        }
        let gy = dose_reference.with(|r| r.as_ref().map(|r| r.gy))?;
        let dropped = dose.with(|d| d.as_ref().map(|d| isosurfaces_dropped(d, gy)))?;
        levels_dropped_text(dropped).map(|text| {
            view! { <div class="vrt-reduced" data-testid="vrt-dose-levels-dropped">{text}</div> }
        })
    };
    // Above the wash's colour scale or the isodose legend, as in 2D: the
    // plan being read (no shell nor wash without the reference), the dose
    // hidden (`F`). Its loading and failure are in the middle of the cell.
    let dose_scale_status = Signal::derive(move || -> Option<String> {
        let visible = dose.with(|d| d.as_ref().map(|d| d.visible))?;
        dose_overlay.with(|o| {
            let o = o.as_ref()?;
            match &o.state {
                DoseVolumeState::Ready(_) if o.reference.is_none() => {
                    Some(tr("Dose : lecture du plan…").to_owned())
                }
                DoseVolumeState::Ready(_) if !visible => {
                    Some(hinted("Dose masquée", KeyAction::Overlays))
                }
                _ => None,
            }
        })
    });
    let dose_colormap =
        Signal::derive(move || dose.with(|d| d.as_ref().map_or(Colormap::Rainbow, |d| d.colormap)));
    let dose_unit = Signal::derive(move || {
        dose.with(|d| {
            let Some(d) = d.as_ref() else {
                return String::new();
            };
            dose_overlay.with(|o| match o.as_ref().and_then(|o| o.state.ready()) {
                Some(v) => unit_label(d, &v.info),
                None if d.unit == DoseUnitChoice::Percent => "%".into(),
                None => d.unit.dose_label(&DoseUnits::Gy),
            })
        })
    });
    // The isodose legend of the shells drawn: their levels (the 8 highest
    // visible), then the reference and its source.
    let legend_rows = Signal::derive(move || -> Vec<LegendRow> {
        dose.with(|d| {
            let Some(d) = d.as_ref() else {
                return Vec::new();
            };
            dose_overlay.with(|o| {
                let Some((volume, reference)) = o.as_ref().and_then(DoseOverlay::ready) else {
                    return Vec::new();
                };
                isosurface_levels(d, reference.gy)
                    .into_iter()
                    .map(|(percent, _)| LegendRow {
                        percent,
                        color: line_color(d, percent),
                        label: display_level_label(d, percent, reference.gy, &volume.info.units),
                    })
                    .collect()
            })
        })
    });
    let legend_reference = Signal::derive(move || -> Option<(String, String)> {
        let chosen = dose.with(|d| d.as_ref().map(|d| d.unit))?;
        dose_overlay.with(|o| {
            let o = o.as_ref()?;
            let r = o.reference.as_ref()?;
            let units = o
                .state
                .ready()
                .map_or(DoseUnits::Gy, |v| v.info.units.clone());
            let unit = chosen.for_units(&units);
            Some((
                trf(
                    "Réf. {v} {u}",
                    &[
                        ("v", dose_attr(r.gy * unit.dose_factor())),
                        ("u", unit.dose_label(&units)),
                    ],
                ),
                source_text(&r.source),
            ))
        })
    });
    // Above the colour scale: the PET hidden (`F`).
    let pet_scale_status = Signal::derive(move || {
        fusion
            .with(|f| f.as_ref().is_some_and(|(d, _)| !d.visible))
            .then(|| hinted("TEP masquée", KeyAction::Overlays))
    });
    let pet_colormap = Signal::derive(move || {
        fusion.with(|f| f.as_ref().map_or(Colormap::HotIron, |(d, _)| d.colormap))
    });
    let pet_unit = Signal::derive(move || {
        pet_facts
            .with(|f| f.as_ref().map(|f| f.scale.unit.label()))
            .unwrap_or_default()
    });
    // The crosshair point, projected in CSS pixels (never hidden by the
    // volume); `None` without crosshair or camera, or for a crosshair that
    // is not a point of this volume (another frame of reference, outside its
    // voxels: left by an MPR of another series). The mark's attributes
    // follow it: a rotation moves the mark, it does not rebuild it.
    let mark_store = store.clone();
    let mark = Memo::new(move |_| {
        let crosshair = crosshair.get()?;
        let space = mark_store.patient_space();
        let inside = ready.with(|v| {
            v.as_ref().is_some_and(|ReadyVolume(v)| {
                marks_crosshair(&v.volume, space.as_deref(), &crosshair)
            })
        });
        if !inside {
            return None;
        }
        let point = crosshair.point;
        let camera = state.with(|s| s.as_ref().and_then(|s| s.camera))?;
        let (w, h) = size.get();
        if w == 0 || h == 0 {
            return None;
        }
        let (x, y, _) = camera.project(point, (f64::from(w), f64::from(h)));
        // Behind a beam's-eye view's source: no mark.
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let dpr = device_pixel_ratio();
        Some((x / dpr, y / dpr))
    });
    let mark_text = move |text: fn((f64, f64)) -> String| move || mark.get().map(text);
    let crosshair_mark = view! {
        <svg
            class="vrt-crosshair-layer"
            data-testid="vrt-crosshair"
            style:display=move || if mark.with(Option::is_some) { "block" } else { "none" }
            data-x=mark_text(|(x, _)| format!("{x:.1}"))
            data-y=mark_text(|(_, y)| format!("{y:.1}"))
            xmlns="http://www.w3.org/2000/svg"
        >
            <circle cx=mark_text(|(x, _)| format!("{x:.1}")) cy=mark_text(|(_, y)| format!("{y:.1}")) r="7" />
            <path d=mark_text(|(x, y)| cross_arms(x, y)) />
        </svg>
    };

    // The marks of the structure sets drawn on the CT: their parts of the
    // state (camera, crop, surfaces shown), each a memo.
    let marks = {
        let camera = Memo::new(move |_| state.with(|s| s.as_ref().and_then(|s| s.camera)));
        let crop = Memo::new(move |_| state.with(|s| s.as_ref().and_then(|s| s.crop)));
        let visible =
            Memo::new(move |_| state.with(|s| s.as_ref().is_none_or(|s| s.surfaces_visible)));
        let volume = Signal::derive(move || ready.with(|r| r.as_ref().map(|r| r.0.clone())));
        let own_planes = crate::components::vrt_marks::planes_of(mpr_planes, store.series_uid());
        view! {
            <VrtMarks
                camera=camera.into()
                size=size.into()
                volume=volume
                crop=crop.into()
                structure_sets=structure_sets
                visible=visible.into()
                plan=plan
                on_select_beam=on_select_beam
                on_beam_view=on_beam_view
                mpr_planes=own_planes
                drawn=marks_drawn
                debug=debug
            />
        }
    };

    // The banner of a beam's-eye view: what it looks from, its keys (not in a
    // narrow cell: the title is what matters there), « Quitter ». Its text
    // follows the point and the beam, the tree only whether there is one.
    let bev_title = Memo::new(move |_| bev_shown.with(|t| t.as_ref().map(bev_banner)));
    let bev_keys = Memo::new(move |_| bev_shown.with(|t| t.as_ref().map(bev_help)));
    let bev_banner_shown = Memo::new(move |_| bev_title.with(Option::is_some));
    let narrow =
        Memo::new(move |_| f64::from(size.get().0) / device_pixel_ratio() < NARROW_CELL_CSS_PX);
    let bev_banner_view = move || {
        bev_banner_shown.get().then(|| {
            view! {
                <div class="vrt-bev-banner" class:narrow=move || narrow.get() data-testid="vrt-bev-banner">
                    <div class="vrt-bev-text">
                        <div class="vrt-bev-title">{move || bev_title.get().unwrap_or_default()}</div>
                        <div class="vrt-bev-help">{move || bev_keys.get().unwrap_or_default()}</div>
                    </div>
                    <button
                        type="button"
                        data-testid="vrt-bev-exit"
                        title=move || tr("Quitter la vue du faisceau")
                        on:click=move |_| {
                            state.update(|s| {
                                if let Some(s) = s.as_mut() {
                                    s.leave_bev();
                                }
                            });
                        }
                    >
                        {tr("Quitter")}
                    </button>
                </div>
            }
        })
    };

    view! {
        <div class="viewport vrt" class:bev=move || bev_shown.with(Option::is_some) node_ref=viewport_ref data-testid=format!("viewport-{index}")>
            <canvas
                node_ref=canvas_ref
                on:pointerdown=on_pointer_down
                on:pointermove=on_pointer_move
                on:pointerup=on_pointer_up
                on:pointercancel=on_pointer_up
                on:wheel=on_wheel
                on:dblclick=on_double_click
                on:contextmenu=|ev| ev.prevent_default()
            ></canvas>
            {marks}
            {crosshair_mark}
            // Under the presets and the views, in one column: a beam's-eye
            // view's banner, then the top letter, never under it however many
            // lines the banner takes.
            <div class="vrt-top">
                {bev_banner_view}
                {marker("orientation-top", "top", 0)}
            </div>
            {marker("orientation-right", "right", 1)}
            {marker("orientation-bottom", "bottom", 2)}
            {marker("orientation-left", "left", 3)}
            <div class="vrt-presets">
                <button
                    type="button"
                    class="vrt-preset-toggle"
                    data-testid="vrt-preset"
                    aria-haspopup="true"
                    aria-expanded=move || presets_open.get().to_string()
                    title=move || tr("Préréglage de rendu")
                    on:click=move |_| presets_open.update(|o| *o = !*o)
                >
                    <span class="vrt-swatch" style=move || format!("background: {}", current_swatch())></span>
                    <span>{move || preset_label(preset_id.get())}</span>
                </button>
                <div class="vrt-preset-list" role="group" aria-label=move || tr("Préréglage de rendu") hidden=move || !presets_open.get()>
                    {preset_items}
                </div>
            </div>
            <div class="vrt-views" role="group" aria-label=move || tr("Vues standard")>
                {VIEWS
                    .iter()
                    .map(|&(view, key, letter)| {
                        view! {
                            <button
                                type="button"
                                data-testid=format!("vrt-view-{key}")
                                title=move || view_title(view)
                                aria-label=move || view_title(view)
                                on:click=move |_| show_view(view)
                            >
                                {letter}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            <Show when=move || fusion.with(Option::is_some)>
                <ColorScale colormap=pet_colormap window=pet_window unit=pet_unit status=pet_scale_status />
            </Show>
            // The dose: its wash's colour scale, or the legend of its shells.
            <Show when=move || dose_style.get() == Some(DoseStyle::Wash)>
                <ColorScale
                    colormap=dose_colormap
                    window=dose_window
                    unit=dose_unit
                    status=dose_scale_status
                    class=Signal::stored("dose-scale".to_owned())
                    status_testid="dose-scale-status"
                />
            </Show>
            <Show when=move || dose_style.get() == Some(DoseStyle::Lines)>
                <IsodoseLegend
                    rows=legend_rows
                    reference=legend_reference
                    status=dose_scale_status
                    class=Signal::stored("dose-scale".to_owned())
                />
            </Show>
            <div class="vrt-notes">
                {move || overlay_note.get().map(|note| view! { <div class="vrt-reduced vrt-overlay-note" data-testid="vrt-overlay-note">{note.text()}</div> })}
                {surfaces_dropped}{surfaces_reduced}{dose_levels_dropped}{dose_reduced}{pet_reduced}{reduced}
            </div>
            {move || picked_text().map(|text| view! { <div class="vrt-picked" data-testid="vrt-picked">{text}</div> })}
            // The surfaces', the PET's and the dose's loading and failures,
            // stacked low in the middle: the CT stays in view.
            <div class="vrt-statuses">
            {move || {
                surfaces_loading().map(|(ratio, text)| {
                    view! {
                        <div class="vrt-pet-status vrt-surfaces-status" data-testid="vrt-surfaces-loading">
                            <span>{text}</span>
                            <div class="load-progress">
                                <div class="load-progress-fill" style=format!("width: {:.1}%", ratio * 100.0)></div>
                            </div>
                        </div>
                    }
                })
            }}
            {move || surfaces_failure().map(|e| view! { <div class="vrt-pet-status vrt-surfaces-status error" data-testid="vrt-surfaces-error">{e}</div> })}
            {move || {
                pet_loading_now().map(|(ratio, text)| {
                    view! {
                        <div class="vrt-pet-status" data-testid="vrt-pet-loading">
                            <span>{text}</span>
                            <div class="load-progress">
                                <div class="load-progress-fill" style=format!("width: {:.1}%", ratio * 100.0)></div>
                            </div>
                        </div>
                    }
                })
            }}
            {move || pet_failure().map(|e| view! { <div class="vrt-pet-status error" data-testid="vrt-pet-error">{e}</div> })}
            {move || {
                dose_loading_now().map(|(ratio, text)| {
                    view! {
                        <div class="vrt-pet-status vrt-dose-status" data-testid="vrt-dose-loading">
                            <span>{text}</span>
                            <div class="load-progress">
                                <div class="load-progress-fill" style=format!("width: {:.1}%", ratio * 100.0)></div>
                            </div>
                        </div>
                    }
                })
            }}
            {move || dose_failure().map(|e| view! { <div class="vrt-pet-status vrt-dose-status error" data-testid="vrt-dose-error">{e}</div> })}
            </div>
            {move || {
                loading().map(|(ratio, text)| {
                    view! {
                        <div class="vrt-loading" data-testid="vrt-loading">
                            <span>{text}</span>
                            <div class="load-progress">
                                <div class="load-progress-fill" style=format!("width: {:.1}%", ratio * 100.0)></div>
                            </div>
                        </div>
                    }
                })
            }}
            {move || failure().map(|e| view! { <div class="viewport-status error" data-testid="vrt-error">{e}</div> })}
            {debug.then(|| view! {
                <div class="overlay debug" data-testid="debug-stats">
                    {move || format!("Rendu {:.1} ms", draw_ms.get())}
                </div>
            })}
        </div>
    }
}
