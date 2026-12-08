//! 3D volume rendering (VRT) in the viewer: the volume of a CT or MR series
//! built for the 3D view (`VrtVolumes`, like the PET and dose overlays,
//! reduced to fit the 3D budget and the texture size; an MR's reference
//! intensity `H`, to which its presets are relative), the rules for opening
//! it, and the state of a 3D cell (`VrtState`, pure), kept by the workspace.

use std::borrow::Borrow;
use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

use oxideviewer_core::camera::drag_window;
use oxideviewer_core::fusion::{BaseCandidate, NoBase, choose_base_own_study_first};
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::image::VoiWindow;
use oxideviewer_core::rtplan::{BeamFrame, ReferenceDose};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::SeriesSummary;
use oxideviewer_core::volume::{Volume, choose_reduction};
use oxideviewer_core::vrt::{
    BEV_MIN_HALF_MM, Camera3D, CropBox, DEFAULT_SURFACE_OPACITY, IsoLevel, LUT_SIZE,
    MAX_ISOSURFACES, MAX_STEPS, Modality3d, Mode, OVERLAY_DENSITY, OverlayParams, OverlayRender,
    Preset, RenderParams, View, bake_lut, default_preset, fit_scale, preset, preset_modality,
    presets_for, reference_of_sample, value_bound,
};
use oxideviewer_core::wsi::is_slide;

use crate::components::viewport::Crosshair;
use crate::data::SeriesStore;
use crate::dose::{
    DEFAULT_DOSE_OPACITY, DoseDisplay, DoseMode, DoseStyle, DoseVolume, display_thresholds,
    line_color, unit_label, visible_thresholds, wash_band_gy, wash_window_gy,
};
use crate::fusion::{PetDisplay, PetMode, PetVolume, fusion_window, mpr_source};
use crate::i18n::{tr, trf};
use crate::keymap::KeyAction;
use crate::overlay_volumes::{OverlayKey, OverlayVolumeState, OverlayVolumes, PlaneStats};

/// Prefix of the pseudo-UID of a 3D cell (`vrt:<series>`).
const VRT_PREFIX: &str = "vrt:";
/// Preset of a new 3D cell of a CT (`default_preset`).
pub const DEFAULT_PRESET: &str = "bone";
/// Bound of the transfer function shift of a CT, in HU (the slider's range).
pub const MAX_SHIFT: f32 = 1000.0;
/// Bound of the transfer function shift of an MR, as a fraction of its
/// reference intensity `H` (± 50 %).
pub const MAX_SHIFT_MR: f32 = 0.5;
/// Shift of an MR per pixel of a horizontal right drag, as a fraction of `H`:
/// the slider's range in 1000 px, as a CT's.
const MR_SHIFT_PER_PX: f64 = 0.001;
/// Largest value of the volume's `R16F` texture (the largest finite half
/// float): an MR beyond it is refused, never drawn infinite.
pub const MAX_TEXTURE_VALUE: f32 = 65504.0;
/// Whether the GPU draws the DRR (`Mode::Drr`, `u_mode` 3 of `render/volume_shaders.rs`, spec
/// « vrt-rtplan » §9): the menus offer the « DRR » preset (`menu_presets`) only when it does, so
/// that no one picks a preset the cell would not draw. The shader's blocks 5 and 6 quater mirror
/// the oracle's (`e2e/tests/vrt-drr.spec.mjs`).
pub const DRR_DRAWN: bool = true;
/// Bound of the opacity scale (200 %).
pub const MAX_OPACITY_SCALE: f32 = 2.0;
/// Vertical drag (CSS px) that adds 100 % of opacity.
const OPACITY_DRAG_PX: f64 = 100.0;
/// Rotation of an arrow key: 15°.
const KEY_TURN: f64 = std::f64::consts::PI / 12.0;
/// `MAX_3D_TEXTURE_SIZE` that every WebGL2 context offers.
pub const DEFAULT_MAX_TEXTURE_SIZE: usize = 2048;

/// Memory budget of the texture of the functional overlay of a 3D cell (its
/// PET or its dose, `Functional3d`): 32 Mi voxels of 2 bytes (64 Mio).
pub const OVERLAY_3D_BUDGET_VOXELS: u64 = 32 << 20;
/// Foci threshold of a PET whose SUV is known, in SUV.
const DEFAULT_THRESHOLD_SUV: f64 = 2.5;
/// Foci threshold of a PET without a reliable SUV, as a fraction of the window.
const DEFAULT_THRESHOLD_FRACTION: f64 = 0.4;

/// How the PET is drawn in a 3D cell (the overlay render of the core).
pub type PetRender = OverlayRender;

/// `data-vrt-pet-render` of a PET render.
pub fn render_key(render: PetRender) -> &'static str {
    match render {
        PetRender::Mip => "mip",
        PetRender::Volume => "volume",
        PetRender::Isosurfaces => "isosurfaces",
    }
}

/// The volume shown by a 3D cell, and how it was reduced from its series.
#[derive(Debug)]
pub struct VrtVolume {
    pub volume: Volume,
    /// Block size in native voxels (columns, rows, slices); `[1, 1, 1]`
    /// at native resolution.
    pub reduction: [u32; 3],
    /// Columns, rows and slices of the series.
    pub native_dims: [usize; 3],
    /// Voxel spacings of the series (mm), along the same axes.
    pub native_spacing: [f64; 3],
    /// Of an MR: its reference intensity `H` (`core::vrt::reference_intensity`
    /// of the values built, reduced if they are, sampled plane by plane as
    /// they completed), to which its presets and shift are relative; `None`
    /// without signal, and for a CT (its presets in HU).
    pub reference: Option<f32>,
    /// Of an MR whose pixel module and rescale allow a value beyond the
    /// texture's `± MAX_TEXTURE_VALUE` (`value_bound`): its largest `|v|`,
    /// tracked plane by plane (`volume_refusal` refuses one beyond it);
    /// `None` when the metadata already keep it within, and for a CT.
    pub max_value: Option<f32>,
}

impl VrtVolume {
    /// `from_stats` of a volume built at once: its planes gathered here, as
    /// the frame sink gathers them (tests).
    #[cfg(test)]
    pub(crate) fn new(volume: Volume, stack: &ImageStack, range: Range<usize>) -> VrtVolume {
        let (max, sample) = vrt_watch(stack, range.clone());
        let dims = [volume.cols, volume.rows, volume.slices];
        let mut stats = PlaneStats::new(dims, max, sample);
        let plane = volume.cols * volume.rows;
        if plane > 0 {
            for (k, values) in volume.values().chunks(plane).enumerate() {
                stats.observe(k, values);
            }
        }
        VrtVolume::from_stats(volume, stack, range, stats)
    }

    /// The 3D volume of frames `range` of `stack`, as built (possibly
    /// reduced) by the overlay builder: the reduction is read back from
    /// the spacings, which a block of `f` voxels multiplies by `f` exactly.
    /// What `vrt_watch` asked of its planes, gathered as each completed,
    /// gives an MR its reference (the select of at most 2^20 values: a few
    /// ms) and, if its metadata allow too large a value, its largest `|v|`.
    pub fn from_stats(
        volume: Volume,
        stack: &ImageStack,
        range: Range<usize>,
        stats: PlaneStats,
    ) -> VrtVolume {
        let spacing = [volume.col_spacing, volume.row_spacing, volume.slice_spacing];
        let first = range.start;
        let (native_dims, native) = native_grid(stack, range)
            .unwrap_or(([volume.cols, volume.rows, volume.slices], spacing));
        let reduction: [u32; 3] = std::array::from_fn(|a| {
            let f = spacing[a] / native[a];
            if f.is_finite() && f >= 1.5 {
                f.round() as u32
            } else {
                1
            }
        });
        let mr = stack_modality(stack, first) == Some(Modality3d::Mr);
        let (reference, max_value) = if mr {
            (stats.sample.and_then(reference_of_sample), stats.max)
        } else {
            (None, None)
        };
        VrtVolume {
            native_spacing: std::array::from_fn(|a| spacing[a] / f64::from(reduction[a])),
            native_dims,
            reduction,
            volume,
            reference,
            max_value,
        }
    }

    /// Whether the volume is shown below the resolution of its series.
    pub fn is_reduced(&self) -> bool {
        self.reduction != [1, 1, 1]
    }
}

/// Modality of frame `index` of `stack`, when the 3D renders it.
fn stack_modality(stack: &ImageStack, index: usize) -> Option<Modality3d> {
    if index >= stack.len() {
        return None;
    }
    let modality = stack
        .meta(index)
        .raw
        .str(dicom_dictionary_std::tags::MODALITY)?;
    Modality3d::from_dicom(&modality)
}

/// What the 3D of frames `range` of `stack` gathers from each plane of its
/// volume as it is built (`PlaneStats`): nothing of a CT; of an MR, the
/// sample of its reference intensity, and its largest `|v|` only when some
/// frame's pixel module and rescale allow one beyond `± MAX_TEXTURE_VALUE`
/// (`value_bound`; nearly every MR is settled by its metadata).
fn vrt_watch(stack: &ImageStack, range: Range<usize>) -> (bool, bool) {
    if range.is_empty() || stack_modality(stack, range.start) != Some(Modality3d::Mr) {
        return (false, false);
    }
    let end = range.end.min(stack.len());
    let settled = (range.start..end)
        .all(|i| value_bound(stack.meta(i)).is_some_and(|b| b <= f64::from(MAX_TEXTURE_VALUE)));
    (!settled, true)
}

/// What `VolumeRenderer::begin_upload` reads: the volume, without a copy.
impl Borrow<Volume> for VrtVolume {
    fn borrow(&self) -> &Volume {
        &self.volume
    }
}

/// Columns, rows and slices of frames `range` of `stack`, and their
/// spacings (mm): pixel spacing of the first frame, mean distance between
/// slices; `None` without pixel module or patient geometry.
fn native_grid(stack: &ImageStack, range: Range<usize>) -> Option<([usize; 3], [f64; 3])> {
    if range.is_empty() || range.end > stack.len() {
        return None;
    }
    let pixel = stack.meta(range.start).pixel.as_ref()?;
    let first = stack.plane(range.start)?;
    let last = stack.plane(range.end - 1)?;
    let n = range.len();
    let slice = if n > 1 {
        (last.position - first.position).norm() / (n - 1) as f64
    } else {
        first.slice_thickness.unwrap_or(1.0)
    };
    Some((
        [usize::from(pixel.columns), usize::from(pixel.rows), n],
        [first.col_spacing, first.row_spacing, slice],
    ))
}

fn build_vrt(
    volume: Volume,
    stack: &ImageStack,
    range: Range<usize>,
    stats: PlaneStats,
) -> Result<VrtVolume, String> {
    Ok(VrtVolume::from_stats(volume, stack, range, stats))
}

/// Why the 3D volume of `stack` failed: `n` frames unreadable (a CT's
/// slices said so; another series' neutrally).
fn unreadable_vrt(stack: &ImageStack, n: usize) -> String {
    let n = ("n", n.to_string());
    if stack.is_empty() || stack_modality(stack, 0) == Some(Modality3d::Ct) {
        trf("{n} coupes CT illisibles", &[n])
    } else {
        trf("{n} coupes illisibles", &[n])
    }
}

/// The 3D volumes of the workspace, one per series shown in 3D.
pub type VrtVolumes = OverlayVolumes<VrtVolume>;

impl OverlayVolumes<VrtVolume> {
    /// Starts building the 3D volume of `store` (a CT or MR series) from
    /// its frames as they arrive, reduced by `vrt_reduction`, its planes
    /// gathered as `vrt_watch` says; idempotent.
    pub fn ensure(&self, store: &SeriesStore) {
        self.ensure_key_watched(
            store,
            OverlayKey::series(store.series_uid()),
            build_vrt,
            vrt_reduction,
            vrt_watch,
            unreadable_vrt,
        );
    }

    /// Builds the 3D volume of `store` again if it failed (the 3D asked for
    /// again), the frames given up downloaded again; nothing otherwise.
    pub fn retry(&self, store: &SeriesStore) {
        if self.forget_failed(&OverlayKey::series(store.series_uid())) {
            store.retry_failed_frames();
            self.ensure(store);
        }
    }

    /// State of the 3D volume of series `series` (tracked).
    pub fn state(&self, series: &str) -> Option<OverlayVolumeState<VrtVolume>> {
        self.state_of(&OverlayKey::series(series))
    }

    /// Forgets the 3D volumes of the series not in `used`.
    pub fn retain(&self, used: &[String]) {
        let keys: Vec<OverlayKey> = used.iter().map(|s| OverlayKey::series(s)).collect();
        self.retain_keys(&keys);
    }
}

/// Pseudo-UID of the 3D cell of `series`.
pub fn vrt_uid(series: &str) -> String {
    format!("{VRT_PREFIX}{series}")
}

/// Series shown by the 3D cell `uid`; `None` for any other UID.
pub fn vrt_base(uid: &str) -> Option<&str> {
    uid.strip_prefix(VRT_PREFIX).filter(|s| !s.is_empty())
}

/// The acquired series behind the UID a cell shows: the series of a 3D
/// cell, of an MPR plane or of the videos a series sets apart, else the UID
/// itself.
pub fn cell_source(uid: &str) -> &str {
    vrt_base(uid)
        .or_else(|| crate::video::video_base(uid))
        .unwrap_or_else(|| crate::fusion::mpr_source(uid))
}

/// Whether an RT structure set or a segmentation drawn on series `reference`,
/// opened or targeted in a cell showing `cell`, leaves that cell in 3D (spec
/// « vrt-rt-seg-dose » §8, Décisions 13 bis and 14): only when the cell is
/// the 3D of that very series (`vrt:<reference>`), which then shows it as
/// surfaces; anywhere else (a 2D cell, an MPR plane, the 3D of another
/// series) the cell goes to the reference series in 2D as before.
pub fn keeps_3d_for(reference: &str, cell: Option<&str>) -> bool {
    !reference.is_empty() && cell.and_then(vrt_base) == Some(reference)
}

/// Depth (mm) in front of a perspective camera's eye below which a point is
/// not recentred on (behind the eye, or on it).
const RECENTRE_NEAR_MM: f64 = 1e-6;

/// Recentres `camera` on patient point `point` (the target button of an
/// object on its 3D cell): rotation, zoom (`scale`, `fit`) and eye kept, the
/// point at the centre of the canvas. Orthographic, the target is the point
/// (the view then turns about it); in perspective, the target moves in its
/// image plane to where the line from the eye through the point crosses it
/// (the magnification is kept). Nothing for a point that is not a number or
/// not in front of the eye. Whether the camera changed.
pub fn recentre(camera: &mut Camera3D, point: Vec3) -> bool {
    if ![point.x, point.y, point.z].iter().all(|c| c.is_finite()) {
        return false;
    }
    let target = match camera.eye {
        None => point,
        Some(eye) => {
            let toward = camera.rotation[2];
            // Depths in front of the eye of the point and of the image plane.
            let depth = (eye - point).dot(toward);
            let plane = (eye - camera.target).dot(toward);
            if !(depth > RECENTRE_NEAR_MM && plane.is_finite()) {
                return false;
            }
            eye + (point - eye).scale(plane / depth)
        }
    };
    if camera.target == target {
        return false;
    }
    camera.target = target;
    true
}

/// What the « 3D » button opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VrtOpen {
    /// The active cell shows the 3D of its series.
    Here,
    /// The three MPR planes and the 3D, in a 2 × 2 layout.
    WithMpr,
}

/// Why a series does not open in 3D.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VrtRefusal {
    /// Neither a CT nor an MR.
    NotCtOrMr,
    /// An MR without a positive voxel: no reference intensity (once built).
    MrWithoutSignal,
    /// An MR with a value beyond the texture's half floats (once built).
    OutOfRange,
    Slide,
    Localizer,
    /// Not a regular volume, and why.
    NotVolume(String),
}

impl VrtRefusal {
    /// The message shown in the toolbar status.
    pub fn message(&self) -> String {
        match self {
            VrtRefusal::NotCtOrMr => tr("3D réservée aux séries CT et IRM.").into(),
            VrtRefusal::MrWithoutSignal => tr("3D indisponible : IRM sans signal.").into(),
            VrtRefusal::OutOfRange => {
                tr("3D indisponible : valeurs hors de la plage de la 3D.").into()
            }
            VrtRefusal::Slide => tr("3D indisponible pour une lame de microscopie.").into(),
            VrtRefusal::Localizer => {
                tr("3D indisponible pour une série de repérage (LOCALIZER).").into()
            }
            VrtRefusal::NotVolume(e) => trf("3D indisponible : {e}", &[("e", e.clone())]),
        }
    }
}

/// Whether the stack shows localizers: a series of localizers only (those
/// of a series that holds other images stand apart from its stack,
/// `ImageStack::localizers`).
fn is_localizer(stack: &ImageStack) -> bool {
    stack
        .instances
        .iter()
        .any(oxideviewer_core::study::is_localizer)
}

/// Whether series `stack` of modality `modality` opens in 3D: a CT or an
/// MR, neither a slide nor a localizer, whose geometry makes a regular volume
/// (any size: the 3D volume is reduced to fit). What its values refuse is
/// known once the volume is built (`volume_refusal`).
pub fn can_open_vrt(stack: &ImageStack, modality: &str) -> Result<(), VrtRefusal> {
    if is_slide(&stack.instances) {
        return Err(VrtRefusal::Slide);
    }
    if Modality3d::from_dicom(modality).is_none() {
        return Err(VrtRefusal::NotCtOrMr);
    }
    if is_localizer(stack) {
        return Err(VrtRefusal::Localizer);
    }
    Volume::validate(stack, usize::MAX).map_err(|e| VrtRefusal::NotVolume(e.to_string()))
}

/// Why the built `volume` of a series of `modality` is not drawn: an MR
/// without signal (no reference intensity, its presets would mean nothing)
/// or with a value beyond `± MAX_TEXTURE_VALUE` (infinite in the texture);
/// never a CT (its 3D unchanged).
pub fn volume_refusal(volume: &VrtVolume, modality: Modality3d) -> Option<VrtRefusal> {
    match modality {
        Modality3d::Ct => None,
        Modality3d::Mr if volume.reference.is_none() => Some(VrtRefusal::MrWithoutSignal),
        Modality3d::Mr => volume
            .max_value
            .is_some_and(|m| m > MAX_TEXTURE_VALUE)
            .then_some(VrtRefusal::OutOfRange),
    }
}

/// Whether the 3D of `volume`, a series whose points lie in `space`
/// (`SeriesStore::patient_space`), marks `crosshair`: set in the same space,
/// on a point within its voxels.
pub fn marks_crosshair(volume: &Volume, space: Option<&str>, crosshair: &Crosshair) -> bool {
    crosshair.space.is_some()
        && crosshair.space.as_deref() == space
        && volume.contains(crosshair.point)
}

/// What « MPR + 3D » opens for a series the 3D accepts (`can_open_vrt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MprAnd3d {
    /// The three MPR planes and the 3D, in a 2 × 2 layout.
    Both,
    /// The 3D alone in the active cell, the layout kept: the MPR volume
    /// cannot be built, for this reason.
    VrtOnly(String),
}

/// What « MPR + 3D » opens for `stack`, whose MPR volume (`f32` at native
/// resolution) may take `mpr_budget` bytes: the 3D reduces any series to
/// fit, the MPR does not (a thin CT of 600 slices of 512² is over 512 Mio).
pub fn mpr_and_3d(stack: &ImageStack, mpr_budget: usize) -> MprAnd3d {
    match Volume::validate(stack, mpr_budget) {
        Ok(()) => MprAnd3d::Both,
        Err(e) => MprAnd3d::VrtOnly(e.to_string()),
    }
}

/// The message saying why « MPR + 3D » showed the 3D alone.
pub fn vrt_only_message(why: &str) -> String {
    trf(
        "MPR indisponible : {e} ; 3D seule.",
        &[("e", why.to_owned())],
    )
}

/// Sampling of the rays: a step of 1, ½ or ¼ of the finest voxel spacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Quality {
    Fast,
    #[default]
    Normal,
    Fine,
}

impl Quality {
    /// Step as a fraction of the finest voxel spacing.
    pub fn step_factor(self) -> f64 {
        match self {
            Quality::Fast => 1.0,
            Quality::Normal => 0.5,
            Quality::Fine => 0.25,
        }
    }
}

/// The beam a 3D cell looks from (beam's-eye view): beam `beam` of the plan
/// of SOP Instance UID `plan`, at the control point of the « Plan » tab
/// (`plans::bev_target` gives its frame and half width).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BevView {
    pub plan: String,
    pub beam: Option<i32>,
}

/// What a 3D cell shows of its series, kept by the workspace (one per
/// cell, surviving layouts).
#[derive(Debug, Clone, PartialEq)]
pub struct VrtState {
    /// UID of the series shown.
    pub base: String,
    /// Its modality: the presets offered and the unit of the shift.
    pub modality: Modality3d,
    /// `None`: the default view, set at the first drawing. In a beam's-eye
    /// view, the perspective camera from the beam's source (`bev_camera`).
    pub camera: Option<Camera3D>,
    /// The beam the cell looks from; `None`: the orbit camera.
    pub bev: Option<BevView>,
    /// The camera before the beam's-eye view, given back on leaving it
    /// (`None`: the default view at the next drawing).
    pub before_bev: Option<Camera3D>,
    /// Id of the preset, one of its modality's (`core::vrt::presets_for`).
    pub preset: &'static str,
    /// Of a CT, HU added to every point of the transfer function (and to the
    /// window of the MIP / MinIP modes); in DRR, the attenuation threshold
    /// of its weight (`RenderParams::drr_shift`), never added to its window.
    /// Of an MR, the same as a fraction of its reference intensity `H`
    /// (± `MAX_SHIFT_MR`), added as `shift × H` after its preset is scaled.
    pub shift: f32,
    /// Opacity multiplier, 0 to `MAX_OPACITY_SCALE`.
    pub opacity_scale: f32,
    /// Window of the MIP / MinIP modes set by a drag, before the shift (of
    /// the DRR, in mm of water; of an MR, in its values); `None`: the
    /// preset's.
    pub voi: Option<VoiWindow>,
    /// Phong shading of the composite modes.
    pub shading: bool,
    /// `None`: the whole volume.
    pub crop: Option<CropBox>,
    pub quality: Quality,
    /// How the PET of the cell is drawn.
    pub pet_render: PetRender,
    /// Foci threshold, in modality values; `None`: `default_pet_threshold`.
    pub pet_threshold: Option<f64>,
    /// Opacity of the surfaces per traversal, 0–1 (the « Surfaces » slider; `EXTERNAL`
    /// structures get a quarter of it, `vrt_surfaces::surface_objects`).
    pub surface_opacity: f32,
    /// Whether the surfaces are drawn at all (the « Surfaces » switch).
    pub surfaces_visible: bool,
}

impl VrtState {
    /// The default view and settings of series `base` of `modality`: the
    /// preset the user prefers for it (BF-28), else its modality's default
    /// (`core::vrt::default_preset`).
    pub fn new(base: impl Into<String>, modality: Modality3d) -> VrtState {
        let preset = crate::preferences::with_current(|p| p.vrt_preset(modality));
        VrtState {
            base: base.into(),
            modality,
            camera: None,
            bev: None,
            before_bev: None,
            preset,
            shift: 0.0,
            opacity_scale: 1.0,
            voi: None,
            shading: preset_or_default(preset, modality).shading.enabled,
            crop: None,
            quality: Quality::default(),
            pet_render: PetRender::Mip,
            pet_threshold: None,
            surface_opacity: DEFAULT_SURFACE_OPACITY,
            surfaces_visible: true,
        }
    }

    /// Back to the default view (at the next drawing), out of a beam's-eye
    /// view.
    pub fn reset_view(&mut self) {
        self.camera = None;
        self.bev = None;
        self.before_bev = None;
    }

    /// Back to the default preset and settings, keeping the view (a
    /// beam's-eye view too).
    pub fn reset_settings(&mut self) {
        let (camera, bev, before_bev) = (self.camera, self.bev.take(), self.before_bev);
        *self = VrtState {
            camera,
            bev,
            before_bev,
            ..VrtState::new(std::mem::take(&mut self.base), self.modality)
        };
    }

    /// The cell shows series `base` of `modality`: nothing when it already
    /// does; another series starts from the default view and settings of
    /// its modality (a camera and a crop fit one volume, a preset one
    /// modality: never an MR preset on a CT). Whether the state changed.
    pub fn set_base(&mut self, base: &str, modality: Modality3d) -> bool {
        if self.base == base && self.modality == modality {
            return false;
        }
        *self = VrtState::new(base, modality);
        true
    }

    /// Looks from beam `beam` of plan `plan` (its camera comes at the next
    /// drawing, `bev_camera`), keeping the camera from before unless the cell
    /// already looks from a beam: leaving gives back the orbit camera.
    pub fn enter_bev(&mut self, plan: &str, beam: Option<i32>) {
        if self.bev.is_none() {
            self.before_bev = self.camera;
        }
        self.bev = Some(BevView {
            plan: plan.to_owned(),
            beam,
        });
    }

    /// Back to the camera from before the beam's-eye view (`None`: the
    /// default view at the next drawing); nothing out of it.
    pub fn leave_bev(&mut self) {
        if self.bev.take().is_some() {
            self.camera = self.before_bev.take();
        }
    }

    /// Standard view `view` (a view key or button): out of a beam's-eye view
    /// first (`set_view` keeps a perspective camera's eye: it would orbit
    /// about the source), to the camera from before turned to `view`; a
    /// beam's-eye view entered before the cell's first drawing has none, so
    /// its own camera, without its eye, is turned (target and zoom kept, the
    /// next drawing fits it to the volume, `refit`). Without any camera yet
    /// (no drawing), nothing to turn.
    pub fn show_view(&mut self, view: View) {
        if self.bev.is_some() {
            let beam_eye = self.camera;
            self.leave_bev();
            if self.camera.is_none() {
                self.camera = beam_eye.map(|c| Camera3D { eye: None, ..c });
            }
        }
        if let Some(camera) = self.camera.as_mut() {
            camera.set_view(view);
        }
    }

    /// Recentres the camera on `point` (`recentre`: rotation and zoom
    /// kept); nothing before the first drawing gives the cell its camera.
    /// Whether it changed.
    pub fn recentre(&mut self, point: Vec3) -> bool {
        self.camera
            .as_mut()
            .is_some_and(|camera| recentre(camera, point))
    }

    /// Both: what the `R` key does.
    pub fn reset(&mut self) {
        self.reset_view();
        self.reset_settings();
    }

    /// Switches to preset `id`, with its own transfer function, window and
    /// shading (shift and opacity scale back to neutral); crop, quality,
    /// view (a beam's-eye view too), PET render and surfaces are kept. A
    /// preset of another modality (or unknown) is ignored.
    pub fn select_preset(&mut self, id: &'static str) {
        if preset_modality(id) != Some(self.modality) {
            return;
        }
        self.preset = id;
        self.shift = 0.0;
        self.opacity_scale = 1.0;
        self.voi = None;
        self.shading = preset_or_default(id, self.modality).shading.enabled;
    }

    /// The preset in modality values and the shift to add to it: of a CT,
    /// its preset and shift as they are (HU); of an MR, its preset scaled
    /// by its reference intensity `reference` and the shift times it (an
    /// MR without one is refused before it is drawn, `volume_refusal`:
    /// `H` = 1 meanwhile, for `params` only — neither drag nor window is
    /// read without it, `known`).
    fn resolved(&self, reference: Option<f32>) -> (Preset, f32) {
        let preset = preset_or_default(self.preset, self.modality);
        match self.modality {
            Modality3d::Ct => (preset, self.shift),
            Modality3d::Mr => {
                let h = reference.unwrap_or(1.0);
                (preset.scaled(h), self.shift * h)
            }
        }
    }

    /// Whether the presets can be resolved for real: always of a CT; of an
    /// MR, only with its reference intensity (before it is known, or
    /// without signal, a drag or a window would be made of `H` = 1).
    fn known(&self, reference: Option<f32>) -> bool {
        self.modality == Modality3d::Ct || reference.is_some()
    }

    /// Distance between samples (mm): the quality's fraction of the finest
    /// spacing, doubled during an interaction, never so short that
    /// `MAX_STEPS` samples would not cross the volume's box.
    fn step_mm(&self, volume: &Volume, interactive: bool) -> f32 {
        let mut step = volume.min_spacing() * self.quality.step_factor();
        if interactive {
            step *= 2.0;
        }
        if step.is_nan() || step <= 0.0 {
            step = 1.0;
        }
        let corners = volume.corners();
        let diagonal = (corners[7] - corners[0]).norm();
        step.max(diagonal / (MAX_STEPS - 1) as f64) as f32
    }

    /// Modality values the shift `shift` (resolved, `resolved`) adds to the
    /// centre of the window of `mode`: all of it in MIP / MinIP, nothing in
    /// DRR (a window in mm of water).
    fn window_shift(mode: Mode, shift: f32) -> f64 {
        match mode {
            Mode::Drr => 0.0,
            Mode::Composite | Mode::Mip | Mode::MinIp => f64::from(shift),
        }
    }

    /// Window of the MIP / MinIP / DRR modes of `preset` (resolved) as drawn
    /// (after the resolved `shift` in MIP / MinIP).
    fn window(&self, preset: &Preset, shift: f32) -> Option<VoiWindow> {
        let shift = Self::window_shift(preset.mode, shift);
        self.voi.or(preset.voi).map(|w| VoiWindow {
            center: w.center + shift,
            ..w
        })
    }

    /// The window drawn in the MIP / MinIP / DRR modes (after the shift in
    /// MIP / MinIP; of the DRR, in mm of water; of an MR of reference
    /// intensity `reference`, in its values), as the « 3D » tab shows it;
    /// `None` in the composite modes, and of an MR whose reference is not
    /// known.
    pub fn shown_window(&self, reference: Option<f32>) -> Option<VoiWindow> {
        if !self.known(reference) {
            return None;
        }
        let (preset, shift) = self.resolved(reference);
        if preset.mode == Mode::Composite {
            return None;
        }
        self.window(&preset, shift)
    }

    /// What the renderer (and the CPU oracle) needs to draw `volume`:
    /// the preset (of an MR, scaled by the volume's reference intensity)
    /// shifted, scaled, shaded and cropped as set.
    pub fn params(&self, volume: &VrtVolume, interactive: bool) -> RenderParams {
        let (mut preset, shift) = self.resolved(volume.reference);
        let volume = &volume.volume;
        preset.tf = preset.tf.shifted(shift);
        let mut params =
            RenderParams::for_preset(&preset, volume, self.step_mm(volume, interactive));
        // The same baking, with the opacity scale `for_preset` leaves at 1.
        if self.opacity_scale != 1.0 {
            params.lut = bake_lut(&preset.tf, self.opacity_scale, LUT_SIZE);
        }
        if preset.mode != Mode::Composite
            && let Some(window) = self.window(&preset, shift)
        {
            params.voi = window;
        }
        // DRR: the shift is the attenuation threshold of its weight.
        if preset.mode == Mode::Drr {
            params.drr_shift = self.shift;
        }
        params.shading.enabled = self.shading;
        if let Some(crop) = self.crop {
            params.crop = crop;
        }
        params
    }

    /// Right drag of `(dx, dy)` CSS pixels on a volume of reference
    /// intensity `reference` (an MR's): in the composite modes, 1 HU of
    /// shift per horizontal pixel (of an MR, 0.1 % of `H`) and 100 % of
    /// opacity per 100 px upwards (both bounded); in MIP / MinIP and DRR,
    /// window/level as in 2D. Nothing on an MR whose reference is not
    /// known (yet): its window would be stored in values of `H` = 1.
    pub fn apply_tf_drag(&mut self, dx: f64, dy: f64, reference: Option<f32>) {
        if !self.known(reference) {
            return;
        }
        let (preset, shift) = self.resolved(reference);
        match preset.mode {
            Mode::Composite => {
                let step = match self.modality {
                    Modality3d::Ct => dx as f32,
                    Modality3d::Mr => (dx * MR_SHIFT_PER_PX) as f32,
                };
                let bound = max_shift(self.modality);
                self.shift = (self.shift + step).clamp(-bound, bound);
                self.opacity_scale = (self.opacity_scale - (dy / OPACITY_DRAG_PX) as f32)
                    .clamp(0.0, MAX_OPACITY_SCALE);
            }
            Mode::Mip | Mode::MinIp | Mode::Drr => {
                if let Some(shown) = self.window(&preset, shift) {
                    let dragged = drag_window(&shown, (dx, dy));
                    self.voi = Some(VoiWindow {
                        center: dragged.center - Self::window_shift(preset.mode, shift),
                        ..dragged
                    });
                }
            }
        }
    }

    /// What key `action` does to the cell: views need the camera of a
    /// first drawing (none yet: nothing to turn); a standard view leaves the
    /// beam's-eye view first (`show_view`).
    pub fn apply_key(&mut self, action: VrtKey) {
        match action {
            VrtKey::Reset => self.reset(),
            VrtKey::Rotate(about_up, about_right) => {
                if let Some(camera) = self.camera.as_mut() {
                    let pi = std::f64::consts::PI;
                    camera.rotate(about_up / pi, about_right / pi, (1.0, 1.0));
                }
            }
            VrtKey::View(view) => self.show_view(view),
        }
    }
}

/// Sets the `fit` of `camera` to `fit`, keeping its zoom (`scale / fit`).
/// Whether anything changed.
fn refit_to(camera: &mut Camera3D, fit: f64) -> bool {
    if !fit.is_finite() || fit <= 0.0 || (camera.fit - fit).abs() <= fit * 1e-9 {
        return false;
    }
    if camera.fit.is_finite() && camera.fit > 0.0 {
        camera.scale *= fit / camera.fit;
    } else {
        camera.scale = fit;
    }
    camera.fit = fit;
    true
}

/// Fits `camera` to a canvas of `size` device pixels again, keeping its
/// zoom (`scale / fit`): `fit` is set by `Camera3D::view` for the size of
/// its time. Whether anything changed.
pub fn refit(camera: &mut Camera3D, volume: &Volume, size: (f64, f64)) -> bool {
    refit_to(camera, fit_scale(volume, size))
}

/// Camera of a beam's-eye view of `frame` on a canvas of `size` device pixels
/// (spec « vrt-rtplan » §8): `Camera3D::beam_eye` (`half_mm` around the
/// isocentre fill the smaller side), and, when `previous` is a beam's-eye
/// camera too, its zoom (`scale / fit`) and its offset from its isocentre
/// (along its right and up axes, mm in the isocentre plane) carried over to
/// the new axes: another control point or beam keeps the framing.
pub fn bev_camera(
    previous: Option<&Camera3D>,
    frame: &BeamFrame,
    half_mm: f64,
    size: (f64, f64),
) -> Camera3D {
    let mut camera = Camera3D::beam_eye(frame, half_mm, size);
    let Some((previous, eye)) = previous.and_then(|c| c.eye.map(|eye| (c, eye))) else {
        return camera;
    };
    let zoom = previous.scale / previous.fit;
    if zoom.is_finite() && zoom > 0.0 {
        camera.scale = camera.fit * zoom;
    }
    // Its isocentre: on its central axis, in its image plane (zoom and pan
    // move the target in that plane only).
    let [right, up, toward] = previous.rotation;
    let iso = eye - toward.scale((eye - previous.target).dot(toward));
    let offset = previous.target - iso;
    let (u, w) = (offset.dot(right), offset.dot(up));
    if u.is_finite() && w.is_finite() {
        camera.target = camera.target + camera.rotation[0].scale(u) + camera.rotation[1].scale(w);
    }
    camera
}

/// Whether `camera` looks from the source of `frame` along its axes (eye and
/// rows `[X_g, Y_g, Z_g]` within 10⁻⁹): whatever its zoom and offset.
pub fn is_bev_of(camera: &Camera3D, frame: &BeamFrame) -> bool {
    const SAME: f64 = 1e-9;
    let rows = [frame.axes.gantry_x, frame.axes.gantry_y, frame.axes.z];
    camera
        .eye
        .is_some_and(|eye| (eye - frame.source).norm() <= SAME)
        && camera
            .rotation
            .iter()
            .zip(rows)
            .all(|(a, b)| (*a - b).norm() <= SAME)
}

/// `refit` of a beam's-eye view: the fit comes from the field, `min(w, h) /
/// (2 × half_mm)` (a half width that is not a positive number:
/// `BEV_MIN_HALF_MM`), not from the volume; the zoom is kept. Whether
/// anything changed.
pub fn refit_bev(camera: &mut Camera3D, half_mm: f64, size: (f64, f64)) -> bool {
    let half = if half_mm.is_finite() && half_mm > 0.0 {
        half_mm
    } else {
        BEV_MIN_HALF_MM
    };
    refit_to(camera, size.0.min(size.1) / (2.0 * half))
}

/// Name of preset `id` in the interface language.
pub fn preset_label(id: &str) -> &'static str {
    match id {
        "bone" => tr("Os"),
        "skin" => tr("Peau"),
        "soft" => tr("Tissus mous"),
        "muscle_bone" => tr("Muscles et os"),
        "angio" => tr("Angiographie"),
        "lung" => tr("Poumon"),
        "mip" => "MIP",
        "minip" => "MinIP",
        "drr" => "DRR",
        "mr_soft" => tr("IRM volume"),
        "mr_skin" => tr("IRM surface"),
        "mr_bright" => tr("IRM hypersignaux"),
        "mr_mip" => "MIP",
        _ => "",
    }
}

/// The presets the 3D cell's menu and the « 3D » tab offer for a series of
/// `modality`, in menu order: `core::vrt::presets_for`, the « DRR » (of a CT)
/// only once the GPU draws it (`DRR_DRAWN`).
pub fn menu_presets(modality: Modality3d) -> Vec<Preset> {
    presets_for(modality)
        .into_iter()
        .filter(|p| DRR_DRAWN || p.mode != Mode::Drr)
        .collect()
}

/// Bound of the shift of `modality` (the slider's range): HU of a CT, a
/// fraction of `H` of an MR.
pub fn max_shift(modality: Modality3d) -> f32 {
    match modality {
        Modality3d::Ct => MAX_SHIFT,
        Modality3d::Mr => MAX_SHIFT_MR,
    }
}

/// The shift as the « 3D » tab writes it: « +37 HU » of a CT, « +12 % » (of
/// `H`) of an MR.
pub fn shift_text(shift: f32, modality: Modality3d) -> String {
    // Rounded first: −0 and what rounds to 0 read « +0 », never « -0 ».
    let whole = |v: f32| {
        let v = v.round();
        if v == 0.0 { 0.0 } else { v }
    };
    match modality {
        Modality3d::Ct => format!("{:+.0} HU", whole(shift)),
        Modality3d::Mr => format!("{:+.0} %", whole(shift * 100.0)),
    }
}

/// `data-vrt-modality` of the series of a 3D cell.
pub fn modality_key(modality: Modality3d) -> &'static str {
    match modality {
        Modality3d::Ct => "ct",
        Modality3d::Mr => "mr",
    }
}

/// `data-vrt-mode` of a preset mode.
pub fn mode_key(mode: Mode) -> &'static str {
    match mode {
        Mode::Composite => "composite",
        Mode::Mip => "mip",
        Mode::MinIp => "minip",
        Mode::Drr => "drr",
    }
}

/// Patient letters of the sides of each volume axis (columns, rows, slices),
/// from its min side to its max side: R/L, A/P or F/H of the dominant
/// patient axis of the axis (LPS: +x left, +y posterior, +z head).
pub fn crop_axis_labels(volume: &Volume) -> [(&'static str, &'static str); 3] {
    let axes = [volume.row_cosines, volume.col_cosines, volume.normal];
    axes.map(|d| {
        let (a, b, c) = (d.x.abs(), d.y.abs(), d.z.abs());
        let (positive, negative, component) = if a >= b && a >= c {
            (("R", "L"), ("L", "R"), d.x)
        } else if b >= c {
            (("A", "P"), ("P", "A"), d.y)
        } else {
            (("F", "H"), ("H", "F"), d.z)
        };
        if component >= 0.0 { positive } else { negative }
    })
}

/// A spacing in mm, two decimals at most (`1.4`, `1.25`, `2`).
pub(crate) fn mm(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// What the cell says of a volume shown below the resolution of its series
/// (`None` at native resolution): its size and voxels.
pub fn reduced_text(volume: &VrtVolume) -> Option<String> {
    if !volume.is_reduced() {
        return None;
    }
    let v = &volume.volume;
    Some(trf(
        "Volume réduit : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm",
        &[
            ("c", v.cols.to_string()),
            ("r", v.rows.to_string()),
            ("s", v.slices.to_string()),
            ("x", mm(v.col_spacing)),
            ("y", mm(v.row_spacing)),
            ("z", mm(v.slice_spacing)),
        ],
    ))
}

/// Preset `id` of `modality`, else that modality's default one.
fn preset_or_default(id: &str, modality: Modality3d) -> Preset {
    preset(id)
        .filter(|_| preset_modality(id) == Some(modality))
        .or_else(|| preset(default_preset(modality)))
        .expect("the default preset exists")
}

/// What a key does in an active 3D cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VrtKey {
    /// View and settings back to their defaults.
    Reset,
    /// Turn about the screen-up then the screen-right axis, in radians, in
    /// the direction a drag to the left / upwards turns for negative values
    /// (`Camera3D::rotate` of `(angle × width / π, angle × height / π)`).
    Rotate(f64, f64),
    View(View),
}

impl VrtKey {
    /// Whether the key turns the view (drawn fast, like a drag, until the
    /// keys stop): arrows and standard views, not the reset.
    pub fn turns_view(self) -> bool {
        matches!(self, VrtKey::Rotate(..) | VrtKey::View(_))
    }
}

/// The standard 3D view `n` (1 to 6: anterior, posterior, right, left, head, feet), as the
/// key table numbers them (`KeyAction::View`).
pub fn view_of(n: u8) -> Option<View> {
    Some(match n {
        1 => View::Anterior,
        2 => View::Posterior,
        3 => View::Right,
        4 => View::Left,
        5 => View::Head,
        6 => View::Feet,
        _ => return None,
    })
}

/// What a key action (`crate::keymap`, read in the 3D context) does to a 3D cell's view.
pub fn vrt_key(action: KeyAction) -> Option<VrtKey> {
    Some(match action {
        KeyAction::Reset => VrtKey::Reset,
        KeyAction::TurnLeft => VrtKey::Rotate(-KEY_TURN, 0.0),
        KeyAction::TurnRight => VrtKey::Rotate(KEY_TURN, 0.0),
        KeyAction::TurnUp => VrtKey::Rotate(0.0, -KEY_TURN),
        KeyAction::TurnDown => VrtKey::Rotate(0.0, KEY_TURN),
        KeyAction::View(n) => VrtKey::View(view_of(n)?),
        _ => return None,
    })
}

/// What `F` does in a 3D cell (spec « vrt-rt-seg-dose » §8, Décision 13): whether its
/// overlays and surfaces are shown afterwards — its PET and its dose (`Some(visible)` when it
/// has one) and its surfaces and marks (`Some(drawn)` when its CT has objects for the 3D:
/// `surfaces_visible` and an eye open) all hidden when one of them is shown, else all shown
/// (the bare CT a key away, and back); `None` when it has none of them (the key does nothing).
pub fn f_key_shows(pet: Option<bool>, dose: Option<bool>, surfaces: Option<bool>) -> Option<bool> {
    let all = [pet, dose, surfaces];
    if all.iter().all(Option::is_none) {
        return None;
    }
    Some(!all.contains(&Some(true)))
}

/// What the « 3D » tab says under « Rognage » of what the crop cuts besides the CT: the PET
/// fused in the cell (`pet`) or, without one, its dose (`dose`: the one functional overlay of
/// a 3D cell, the PET first as `one_functional` keeps it), the surfaces and marks of its CT
/// (`surfaces`); `None` when there is only the CT.
pub fn crop_note(pet: bool, dose: bool, surfaces: bool) -> Option<&'static str> {
    match (pet, dose, surfaces) {
        (false, false, false) => None,
        (true, _, false) => Some(tr("Le rognage s'applique aussi à la TEP.")),
        (false, false, true) => Some(tr("Le rognage s'applique aussi aux surfaces.")),
        (true, _, true) => Some(tr("Le rognage s'applique aussi à la TEP et aux surfaces.")),
        (false, true, false) => Some(tr("Le rognage s'applique aussi à la dose.")),
        (false, true, true) => Some(tr("Le rognage s'applique aussi à la dose et aux surfaces.")),
    }
}

/// What a key does in a 3D cell's beam's-eye view, before `vrt_key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BevKey {
    /// The previous (−1) or next (+1) control point.
    Point(i32),
    /// The previous (−1) or next (+1) visible treatment beam of the plan, in
    /// file order.
    Beam(i32),
    /// Back to the camera from before.
    Leave,
    /// Leave, then a standard view.
    LeaveTo(View),
}

/// The action of `key` (`KeyboardEvent.key`, `action` its key action in the 3D context)
/// in a beam's-eye view: ← / → control points, ↑ / ↓ beams and Échap leave (fixed keys),
/// the key of « Vue du faisceau » (`b`) leaves, those of the standard views (`1`–`6`) leave
/// to the views A, P, R, L, H, F; `None` for the others (`R` goes on to `vrt_key`: leave and
/// reset).
pub fn bev_key(key: &str, action: Option<KeyAction>) -> Option<BevKey> {
    Some(match key {
        "ArrowLeft" => BevKey::Point(-1),
        "ArrowRight" => BevKey::Point(1),
        "ArrowUp" => BevKey::Beam(-1),
        "ArrowDown" => BevKey::Beam(1),
        "Escape" => BevKey::Leave,
        _ => match action? {
            KeyAction::BeamView => BevKey::Leave,
            KeyAction::View(n) => BevKey::LeaveTo(view_of(n)?),
            _ => return None,
        },
    })
}

/// The beam a cell looking from `bev` turns to when the beam chosen in the
/// « Plan » tab becomes `selected`: the beam's-eye view follows the chosen
/// beam (its control point is `Plans::point`, the chosen beam's: a view left
/// on another beam would jump back to its first point, and ← / → would move
/// the chosen one's), framing kept (`bev_camera`). The chosen beam when it is
/// another one and `viewable` (`plans::bev_target` succeeds in the cell's
/// frame); `None` otherwise: the view stays as it is.
pub fn bev_after_selection(
    bev: Option<&BevView>,
    selected: Option<&(String, Option<i32>)>,
    viewable: impl Fn(&BevView) -> bool,
) -> Option<BevView> {
    let (bev, (plan, beam)) = (bev?, selected?);
    if bev.plan == *plan && bev.beam == *beam {
        return None;
    }
    let next = BevView {
        plan: plan.clone(),
        beam: *beam,
    };
    viewable(&next).then_some(next)
}

thread_local! {
    static MAX_TEXTURE_SIZE: Cell<usize> = const { Cell::new(DEFAULT_MAX_TEXTURE_SIZE) };
}

/// Largest side of a 3D texture (`MAX_3D_TEXTURE_SIZE`), as read on a
/// WebGL2 context; `DEFAULT_MAX_TEXTURE_SIZE` until then.
pub fn max_texture_size() -> usize {
    MAX_TEXTURE_SIZE.with(Cell::get)
}

/// Records `MAX_3D_TEXTURE_SIZE`; 0 (unreadable) keeps the size known.
pub fn set_max_texture_size(size: usize) {
    if size > 0 {
        MAX_TEXTURE_SIZE.with(|c| c.set(size));
    }
}

/// Foci threshold of `volume` shown in `window` (modality values): 2.5 SUV
/// when the SUV is reliable, else 40 % of the window; within the window.
pub fn default_pet_threshold(volume: &PetVolume, window: (f64, f64)) -> f64 {
    let threshold = if volume.suv.is_ok() {
        volume.scale.from_display(DEFAULT_THRESHOLD_SUV)
    } else {
        window.0 + DEFAULT_THRESHOLD_FRACTION * (window.1 - window.0)
    };
    threshold.max(window.0).min(window.1)
}

/// What the « Rendu 3D » group says when the PET has no reliable SUV: the
/// default foci threshold is then a fraction of the window, in `unit`.
pub fn suv_unavailable_hint(unit: &str) -> String {
    trf(
        "SUV indisponible : seuil par défaut à {p} % de la fenêtre ({u}).",
        &[
            ("p", format!("{:.0}", DEFAULT_THRESHOLD_FRACTION * 100.0)),
            ("u", unit.to_string()),
        ],
    )
}

/// Foci threshold of the PET `display` of a 3D cell, in modality values:
/// the state's, else `default_pet_threshold`, within the fusion window.
pub fn pet_threshold(display: &PetDisplay, volume: &PetVolume, state: &VrtState) -> f64 {
    let (lower, upper) = fusion_window(display, volume);
    state
        .pet_threshold
        .unwrap_or_else(|| default_pet_threshold(volume, (lower, upper)))
        .max(lower)
        .min(upper)
}

/// What the ray caster needs to draw the PET `display` of a 3D cell; `None`
/// when it is not fused, hidden or fully transparent.
pub fn pet_overlay_params(
    display: &PetDisplay,
    volume: &PetVolume,
    state: &VrtState,
) -> Option<OverlayParams> {
    if display.mode != PetMode::Fusion
        || !display.visible
        || display.opacity.is_nan()
        || display.opacity <= 0.0
    {
        return None;
    }
    let (lower, upper) = fusion_window(display, volume);
    let threshold = pet_threshold(display, volume, state);
    Some(OverlayParams {
        render: state.pet_render,
        lut: display.colormap.lut_rgba(),
        lower,
        upper,
        threshold,
        opacity: display.opacity,
        density: OVERLAY_DENSITY,
        levels: Vec::new(),
    })
}

/// The PET display a cell keeps when it opens the 3D of `base`: a fusion
/// onto that series (or onto one of its MPR planes) as it is, a PET shown
/// alone after being fused onto it fused again; any other PET is dropped.
pub fn vrt_pet_kept(display: Option<&PetDisplay>, base: &str) -> Option<PetDisplay> {
    let display = display?;
    let on_base = display.base.as_deref().map(mpr_source) == Some(mpr_source(base));
    match display.mode {
        PetMode::Fusion if on_base => Some(display.clone()),
        PetMode::Alone if on_base => Some(display.rebased(base)),
        _ => None,
    }
}

/// The CT whose 3D a cell showing PET series `pet` (with `display`) opens
/// without a search: the series the PET was fused onto before « TEP
/// seule » (an MPR plane counts as its series); `None`: `choose_base`
/// among the study's CT series decides.
pub fn pet_vrt_base(display: Option<&PetDisplay>, pet: &str) -> Option<String> {
    display
        .filter(|d| d.pet_series == pet)
        .and_then(|d| d.base.as_deref())
        .map(|base| mpr_source(base).to_owned())
}

/// Whether a series of `modality` (as the study lists it) can be the base of
/// a 3D cell: a CT or an MR (`Modality3d::from_dicom`).
pub fn is_3d_base_modality(modality: &str) -> bool {
    Modality3d::from_dicom(modality).is_some()
}

/// The series a PET (a dose) `overlay` is drawn in the 3D of, among
/// `candidates` (the study's series): `choose_base` among the CT and MR
/// series only, so CT before MR, then its tie-breakers, those of the
/// overlay's own study (`own`, BF-06) first; never a series of another
/// frame of reference.
pub fn choose_3d_base(
    overlay: &ImageStack,
    candidates: &[BaseCandidate],
    own: &[&str],
) -> Result<String, NoBase> {
    let bases: Vec<BaseCandidate> = candidates
        .iter()
        .filter(|c| is_3d_base_modality(c.modality))
        .copied()
        .collect();
    choose_base_own_study_first(overlay, &bases, &[], own)
}

/// The study's series a 3D cell can show (`is_3d_base_modality`): CT
/// before MR, then by series number (none last).
pub fn vrt_base_series(list: &[SeriesSummary]) -> Vec<SeriesSummary> {
    let mut bases: Vec<SeriesSummary> = list
        .iter()
        .filter(|s| is_3d_base_modality(&s.modality))
        .cloned()
        .collect();
    bases.sort_by_key(|s| {
        (
            Modality3d::from_dicom(&s.modality) != Some(Modality3d::Ct),
            s.series_number.unwrap_or(i32::MAX),
        )
    });
    bases
}

/// Frames of reference of the study's 3D base series of `list` (CT and MR)
/// once each one's is read (`read`: series UID and its frame, `None` for a
/// series without one), sorted without repeats; `None` while one is not
/// read: the « Plan » tab says a plan none of them shares has nothing in 3D.
pub fn vrt_frames(
    list: &[SeriesSummary],
    read: &[(String, Option<String>)],
) -> Option<Vec<String>> {
    let frames: Option<Vec<Option<String>>> = list
        .iter()
        .filter(|s| is_3d_base_modality(&s.modality))
        .map(|s| {
            read.iter()
                .find(|(uid, _)| *uid == s.series_uid)
                .map(|(_, frame)| frame.clone())
        })
        .collect();
    let mut frames: Vec<String> = frames?.into_iter().flatten().collect();
    frames.sort();
    frames.dedup();
    Some(frames)
}

/// `pet_vrt_base` when it is a 3D base, a CT or an MR (`modality_of` a
/// series: its modality as the study lists it): « TEP seule » may have kept
/// a series of another modality, and then `None`: `choose_3d_base` among the
/// study's CT and MR series decides.
pub fn pet_vrt_base_3d(
    display: Option<&PetDisplay>,
    pet: &str,
    modality_of: impl Fn(&str) -> String,
) -> Option<String> {
    pet_vrt_base(display, pet).filter(|uid| is_3d_base_modality(&modality_of(uid)))
}

/// The PET a cell showing PET series `pet` (with `display`) brings into the
/// 3D of CT `ct`: fused onto it with the display's settings of a fusion
/// (`PetDisplay::rebased`: a PET alone takes those of a new fusion, its
/// visibility kept), a new fusion without a display of that PET.
pub fn pet_vrt_display(display: Option<&PetDisplay>, pet: &str, ct: &str) -> PetDisplay {
    display
        .filter(|d| d.pet_series == pet)
        .map_or_else(|| PetDisplay::fusion(pet, ct), |d| d.rebased(ct))
}

/// Reduction of the overlay volume (PET or dose) of `dims` voxels of
/// `spacing` mm shown in 3D: within `OVERLAY_3D_BUDGET_VOXELS` and the
/// texture size.
pub fn overlay_3d_reduction_of(dims: [usize; 3], spacing: [f64; 3]) -> [u32; 3] {
    choose_reduction(dims, spacing, OVERLAY_3D_BUDGET_VOXELS, max_texture_size())
}

/// `overlay_3d_reduction_of` for `volume`.
pub fn overlay_3d_reduction(volume: &Volume) -> [u32; 3] {
    overlay_3d_reduction_of(
        [volume.cols, volume.rows, volume.slices],
        [volume.col_spacing, volume.row_spacing, volume.slice_spacing],
    )
}

/// The functional overlay of a 3D cell: its PET or its dose, never both
/// (`one_functional`), with what drawing it needs. Volumes compare by
/// identity (a `Memo` of it changes when another volume replaces one, not
/// when the same values are built again).
#[derive(Debug, Clone)]
pub enum Functional3d {
    Pet {
        display: PetDisplay,
        volume: Arc<PetVolume>,
    },
    Dose {
        display: DoseDisplay,
        volume: Arc<DoseVolume>,
        /// The reference dose of the 2D (`resolved_reference`): 100 % of
        /// the levels and of the wash window.
        reference: ReferenceDose,
    },
}

impl PartialEq for Functional3d {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Functional3d::Pet { display, volume },
                Functional3d::Pet {
                    display: d,
                    volume: v,
                },
            ) => Arc::ptr_eq(volume, v) && display == d,
            (
                Functional3d::Dose {
                    display,
                    volume,
                    reference,
                },
                Functional3d::Dose {
                    display: d,
                    volume: v,
                    reference: r,
                },
            ) => Arc::ptr_eq(volume, v) && display == d && reference == r,
            _ => false,
        }
    }
}

impl Functional3d {
    /// The overlay's volume at its native resolution (that of the 2D, and
    /// of the CPU oracle).
    pub fn volume(&self) -> &Volume {
        match self {
            Functional3d::Pet { volume, .. } => &volume.volume,
            Functional3d::Dose { volume, .. } => &volume.volume,
        }
    }

    /// What the texture's values are divided by (`PetVolume::texture_scale`,
    /// `DoseVolume::texture_scale`).
    pub fn texture_scale(&self) -> f32 {
        match self {
            Functional3d::Pet { volume, .. } => volume.texture_scale(),
            Functional3d::Dose { volume, .. } => volume.texture_scale(),
        }
    }

    /// Blocks the texture is reduced by (`overlay_3d_reduction`).
    pub fn reduction(&self) -> [u32; 3] {
        overlay_3d_reduction(self.volume())
    }

    /// What the ray caster needs to draw it (`pet_overlay_params`,
    /// `dose_overlay_params`); `None`: nothing drawn.
    pub fn params(&self, state: &VrtState) -> Option<OverlayParams> {
        match self {
            Functional3d::Pet { display, volume } => pet_overlay_params(display, volume, state),
            Functional3d::Dose {
                display,
                volume,
                reference,
            } => dose_overlay_params(display, volume, reference, state),
        }
    }

    /// `pet` or `dose` (`data-vrt-*` attributes).
    pub fn key(&self) -> &'static str {
        match self {
            Functional3d::Pet { .. } => "pet",
            Functional3d::Dose { .. } => "dose",
        }
    }

    /// Unit of its colour scale or legend, as in 2D: the PET's (`PetScale`),
    /// the dose's (`unit_label`: Gy, or % of the reference).
    pub fn unit(&self) -> String {
        match self {
            Functional3d::Pet { volume, .. } => volume.scale.unit.label(),
            Functional3d::Dose {
                display, volume, ..
            } => unit_label(display, &volume.info),
        }
    }
}

/// What the ray caster needs to draw the dose `display` of a 3D cell, whose
/// 100 % is `reference` (that of the 2D). The style of the 2D decides the
/// render (spec decision 11): isodose lines give « Isosurfaces », a shell per
/// visible level, the `MAX_ISOSURFACES` highest (`isosurfaces_dropped` says
/// how many others), each of its level's 2D colour; a wash gives « MIP », the
/// 2D wash's window, table and opacity, its lower bound the threshold. The
/// wash's table and window go with the shells too (unused by them). `None`
/// when it is not fused, hidden, fully transparent (or of a NaN opacity) or
/// without a usable reference. Neither the volume (its grid and maximum are
/// the texture's) nor the state (its PET render) plays a part today: the
/// arguments of `pet_overlay_params`.
pub fn dose_overlay_params(
    display: &DoseDisplay,
    _volume: &DoseVolume,
    reference: &ReferenceDose,
    _state: &VrtState,
) -> Option<OverlayParams> {
    let gy = reference.gy;
    if display.mode != DoseMode::Fusion
        || !display.visible
        || display.opacity.is_nan()
        || display.opacity <= 0.0
        || !gy.is_finite()
        || gy <= 0.0
    {
        return None;
    }
    let (lower, upper) = wash_window_gy(display, gy);
    let (render, levels) = match display.style {
        DoseStyle::Wash => (OverlayRender::Mip, Vec::new()),
        DoseStyle::Lines => (
            OverlayRender::Isosurfaces,
            isosurface_levels(display, gy)
                .into_iter()
                .map(|(percent, value)| IsoLevel {
                    value,
                    rgb: line_color(display, percent),
                })
                .collect(),
        ),
    };
    Some(OverlayParams {
        render,
        lut: display.colormap.lut_rgba(),
        lower,
        upper,
        // A dose error's MIP: its overdoses beyond the hidden band (the
        // maximum along a ray is the largest overdose).
        threshold: wash_band_gy(display, gy).unwrap_or(lower),
        opacity: display.opacity,
        density: OVERLAY_DENSITY,
        levels,
    })
}

/// The levels of `display` (of `reference` Gy) the 3D draws as shells, as
/// `(percent, Gy)`: the visible ones (`visible_thresholds`: distinct, highest
/// first), the `MAX_ISOSURFACES` highest (those of `dose_overlay_params`, its
/// legend and `data-vrt-dose-levels`); for a dose error both sides of the
/// `MAX_ISOSURFACES / 2` largest (`display_thresholds`: `+p` first, then `−p`).
pub fn isosurface_levels(display: &DoseDisplay, reference: f64) -> Vec<(f64, f64)> {
    let mut shown = visible_thresholds(&display.levels, reference);
    if display.error {
        shown.truncate(MAX_ISOSURFACES / 2);
        let below: Vec<(f64, f64)> = shown.iter().rev().map(|&(p, v)| (-p, -v)).collect();
        shown.extend(below);
    } else {
        shown.truncate(MAX_ISOSURFACES);
    }
    shown
}

/// Visible lines of `display` (distinct, of `reference` Gy; both sides of
/// a dose error) the 3D does not draw as shells: those beyond
/// `isosurface_levels`.
pub fn isosurfaces_dropped(display: &DoseDisplay, reference: f64) -> usize {
    display_thresholds(display, reference)
        .len()
        .saturating_sub(isosurface_levels(display, reference).len())
}

/// What the 3D cell and the « Dose » tab say of the `n` visible levels the 3D
/// does not draw (`isosurfaces_dropped`), never a silent removal; `None` when
/// it draws them all.
pub fn levels_dropped_text(n: usize) -> Option<String> {
    match n {
        0 => None,
        1 => Some(tr("1 niveau non montré en 3D (8 au plus)").to_owned()),
        n => Some(trf(
            "{n} niveaux non montrés en 3D (8 au plus)",
            &[("n", n.to_string())],
        )),
    }
}

/// `data-vrt-dose-render` of a dose of `style` in a 3D cell: the 2D's style
/// decides the render (spec decision 11), isodose lines as isosurfaces, the
/// wash as a MIP.
pub fn dose_render_key(style: DoseStyle) -> &'static str {
    match style {
        DoseStyle::Lines => "isosurfaces",
        DoseStyle::Wash => "mip",
    }
}

/// `R` in a 3D cell (spec « vrt-rt-seg-dose » §8): its dose's wash window
/// and opacity back to their defaults, drawn as isosurfaces again; table,
/// levels, unit, reference and visibility kept, as `R` keeps a PET's table.
pub fn reset_dose_3d(display: &mut DoseDisplay) {
    display.window_pct = None;
    display.opacity = DEFAULT_DOSE_OPACITY;
    display.style = DoseStyle::Lines;
}

/// The dose display a cell keeps when it opens the 3D of `base` (the mirror
/// of `vrt_pet_kept`): a fusion onto that series or one of its MPR planes,
/// a dose shown alone after being fused onto it fused again; any other dose
/// is dropped. A dose entering the 3D is drawn as isosurfaces (`Lines`, its
/// other settings kept); `D` gives it back its wash.
pub fn vrt_dose_kept(display: Option<&DoseDisplay>, base: &str) -> Option<DoseDisplay> {
    let display = display?;
    let on_base = display.base.as_deref().map(mpr_source) == Some(mpr_source(base));
    let kept = match display.mode {
        DoseMode::Fusion if on_base => display.clone(),
        DoseMode::Alone if on_base => display.rebased(base),
        _ => return None,
    };
    Some(DoseDisplay {
        style: DoseStyle::Lines,
        ..kept
    })
}

/// The series whose 3D a cell showing dose series `dose` (with `display`)
/// opens without a search (the mirror of `pet_vrt_base_3d`): the series the
/// dose is or was overlaid on (an MPR plane counts as its series) when it is
/// a CT or an MR (`modality_of` a series: its modality as the study lists
/// it); `None`: `choose_3d_base` among the study's CT and MR series decides.
pub fn dose_vrt_base_3d(
    display: Option<&DoseDisplay>,
    dose: &str,
    modality_of: impl Fn(&str) -> String,
) -> Option<String> {
    display
        .filter(|d| d.dose_series == dose)
        .and_then(|d| d.base.as_deref())
        .map(|base| mpr_source(base).to_owned())
        .filter(|uid| is_3d_base_modality(&modality_of(uid)))
}

/// What a 3D cell says of the functional overlay it no longer shows (one per
/// 3D cell, spec « vrt-rt-seg-dose » decision 12: never one replaced without
/// saying so), in its `vrt-overlay-note`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayNote {
    /// The PET kept or chosen, the dose removed.
    DoseRemoved,
    /// The dose chosen, the PET removed.
    PetRemoved,
}

impl OverlayNote {
    /// The note, translated.
    pub fn text(self) -> &'static str {
        match self {
            OverlayNote::DoseRemoved => tr(
                "Une seule carte en 3D : la dose est retirée (onglet « Dose » pour la montrer à la place de la TEP).",
            ),
            OverlayNote::PetRemoved => tr(
                "Une seule carte en 3D : la TEP est retirée (onglet « TEP » pour la montrer à la place de la dose).",
            ),
        }
    }
}

/// One functional overlay per 3D cell (spec decision 12): when a PET and a
/// dose both arrive in one, the PET is kept and the dose removed, with the
/// note the cell shows; else both as given, without a note.
pub fn one_functional(
    pet: Option<PetDisplay>,
    dose: Option<DoseDisplay>,
) -> (Option<PetDisplay>, Option<DoseDisplay>, Option<OverlayNote>) {
    match (pet, dose) {
        (Some(pet), Some(_)) => (Some(pet), None, Some(OverlayNote::DoseRemoved)),
        (pet, dose) => (pet, dose, None),
    }
}

/// The functional overlays an opening of the 3D brings to the cell showing
/// it (`show_vrt`, spec « vrt-rt-seg-dose » §8): those of the cell the
/// opening started from (« 3D » from a PET or dose cell, « MPR + 3D » from
/// the active cell), `None` each when it brings none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Carried {
    pub pet: Option<PetDisplay>,
    pub dose: Option<DoseDisplay>,
}

/// The functional overlays of a cell that opens the 3D of `base`
/// (`show_vrt`): each `carried` one, else the cell's `own`, kept when it is
/// on `base` or one of its MPR planes (`vrt_pet_kept`, `vrt_dose_kept`: a
/// dose enters as isosurfaces), any other dropped; a PET and a dose both
/// kept, the PET wins and the note says the dose was removed
/// (`one_functional`).
pub fn vrt_overlays_kept(
    carried: Carried,
    own: Carried,
    base: &str,
) -> (Option<PetDisplay>, Option<DoseDisplay>, Option<OverlayNote>) {
    let pet = vrt_pet_kept(carried.pet.or(own.pet).as_ref(), base);
    let dose = vrt_dose_kept(carried.dose.or(own.dose).as_ref(), base);
    one_functional(pet, dose)
}

/// The functional overlays of a cell already showing the 3D of `base` that
/// is given the overlays `carried` (« MPR + 3D » onto its 3D cell): an
/// overlay carried and kept on `base` replaces the cell's own, of either
/// kind, the note saying which one it removed (both carried: the PET wins,
/// as `one_functional`); `None` when it keeps none of them (the cell's
/// overlays unchanged).
pub fn vrt_overlays_brought(
    carried: Carried,
    own: Carried,
    base: &str,
) -> Option<(Option<PetDisplay>, Option<DoseDisplay>, Option<OverlayNote>)> {
    let pet = vrt_pet_kept(carried.pet.as_ref(), base);
    let dose = vrt_dose_kept(carried.dose.as_ref(), base);
    match (pet, dose) {
        (None, None) => None,
        (Some(pet), None) => {
            let note = own.dose.is_some().then_some(OverlayNote::DoseRemoved);
            Some((Some(pet), None, note))
        }
        (None, Some(dose)) => {
            let note = own.pet.is_some().then_some(OverlayNote::PetRemoved);
            Some((None, Some(dose), note))
        }
        (pet, dose) => Some(one_functional(pet, dose)),
    }
}

/// The dose a cell showing dose series `dose` (with `display`) brings into
/// the 3D of CT `ct` (the mirror of `pet_vrt_display`): its display of that
/// dose overlaid on the CT (`DoseDisplay::rebased`: a dose shown alone keeps
/// its instance and settings), else a new overlay of instance `instance`
/// (`choose_instance`); `None` without a display of that dose nor an
/// instance (a series holding no RT Dose).
pub fn dose_vrt_display(
    display: Option<&DoseDisplay>,
    dose: &str,
    ct: &str,
    instance: Option<&str>,
) -> Option<DoseDisplay> {
    match display.filter(|d| d.dose_series == dose) {
        Some(d) => Some(d.rebased(ct)),
        None => instance.map(|sop| DoseDisplay::fusion(dose, sop, ct)),
    }
}

/// What the 3D cell says of a PET uploaded below its resolution (`None` at
/// native resolution): the size and voxels of the reduced grid, and that
/// its maximum is averaged (block means lower the SUVmax).
pub fn pet_reduced_text(volume: &Volume, factors: [u32; 3]) -> Option<String> {
    let args = reduced_grid_args(volume, factors)?;
    Some(trf(
        "TEP réduite : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm ; SUV max moyenné",
        &args,
    ))
}

/// What the 3D cell says of a dose uploaded below its resolution, as
/// `pet_reduced_text`: block means lower its maximum, and move its
/// isosurfaces a little.
pub fn dose_reduced_text(volume: &Volume, factors: [u32; 3]) -> Option<String> {
    let args = reduced_grid_args(volume, factors)?;
    Some(trf(
        "Dose réduite : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm ; maximum moyenné",
        &args,
    ))
}

/// Size (`c`, `r`, `s`) and voxels (`x`, `y`, `z`, mm) of the grid of
/// `volume` reduced by `factors`; `None` at native resolution or for factors
/// without a grid.
fn reduced_grid_args(volume: &Volume, factors: [u32; 3]) -> Option<[(&'static str, String); 6]> {
    if factors == [1, 1, 1] {
        return None;
    }
    let grid = volume.reduced_grid(factors)?;
    Some([
        ("c", grid.dims[0].to_string()),
        ("r", grid.dims[1].to_string()),
        ("s", grid.dims[2].to_string()),
        ("x", mm(grid.spacing[0])),
        ("y", mm(grid.spacing[1])),
        ("z", mm(grid.spacing[2])),
    ])
}

/// What the 3D cell says while its PET is not drawn yet, with the ratio of
/// its bar: the images of its volume read, then the slabs of its texture
/// uploaded (`upload`: done and total); `None` without a PET, once it is
/// uploaded or when it failed.
pub fn pet_loading(
    volume: Option<&OverlayVolumeState<PetVolume>>,
    upload: Option<(usize, usize)>,
) -> Option<(f64, String)> {
    overlay_loading(
        volume,
        upload,
        |args| trf("TEP : chargement {n} / {total} images", args),
        |args| trf("Préparation de la TEP… {p} %", args),
    )
}

/// What the 3D cell says while its dose is not drawn yet, as `pet_loading`:
/// the frames of its instance read, then the slabs of its texture uploaded;
/// `None` without a dose, once it is uploaded or when it failed.
pub fn dose_loading(
    volume: Option<&OverlayVolumeState<DoseVolume>>,
    upload: Option<(usize, usize)>,
) -> Option<(f64, String)> {
    overlay_loading(
        volume,
        upload,
        |args| trf("Dose : chargement {n} / {total} images", args),
        |args| trf("Préparation de la dose… {p} %", args),
    )
}

/// The loading of an overlay of a 3D cell: its upload (`upload` of `p` %),
/// else the images of its volume read (`images` of `n` and `total`).
fn overlay_loading<V>(
    volume: Option<&OverlayVolumeState<V>>,
    upload: Option<(usize, usize)>,
    images: impl Fn(&[(&str, String)]) -> String,
    uploading: impl Fn(&[(&str, String)]) -> String,
) -> Option<(f64, String)> {
    let ratio = |done: usize, total: usize| {
        if total > 0 {
            done as f64 / total as f64
        } else {
            0.0
        }
    };
    if let Some((done, total)) = upload {
        let r = ratio(done, total);
        return Some((r, uploading(&[("p", format!("{:.0}", r * 100.0))])));
    }
    match volume? {
        OverlayVolumeState::Loading { loaded, total } => Some((
            ratio(*loaded, *total),
            images(&[("n", loaded.to_string()), ("total", total.to_string())]),
        )),
        _ => None,
    }
}

/// Reduction of the 3D volume of frames `range` of `stack`: within
/// `memory::Budgets::vrt_voxels` (`VRT_BUDGET_VOXELS` on a workstation) and the texture size
/// (the `ReduceOverlay` of the 3D).
pub fn vrt_reduction(stack: &ImageStack, range: Range<usize>) -> [u32; 3] {
    match native_grid(stack, range) {
        Some((dims, spacings)) => choose_reduction(
            dims,
            spacings,
            crate::memory::budgets().vrt_voxels,
            max_texture_size(),
        ),
        None => [1, 1, 1],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_state_takes_the_preferred_preset() {
        let prefs = crate::preferences::UserPreferences::new();
        let mut site = crate::preferences::Preferences::default();
        site.vrt.ct = Some("lung".into());
        prefs.set_site(site);
        assert_eq!(VrtState::new("1.2", Modality3d::Ct).preset, "lung");
        // A CT's preference says nothing of an MR.
        assert_eq!(VrtState::new("1.2", Modality3d::Mr).preset, "mr_soft");
        let mut state = VrtState::new("1.2", Modality3d::Ct);
        state.preset = "bone";
        state.reset_settings();
        assert_eq!(state.preset, "lung");
    }
    use crate::dose::{DEFAULT_DOSE_OPACITY, DoseUnitChoice, add_level};
    use crate::i18n::{Lang, set_lang};
    use crate::overlay_volumes::OverlayKey;
    use oxideviewer_core::colormap::Colormap;
    use oxideviewer_core::image::VoiFunction;
    use oxideviewer_core::isodose::PRESET_STANDARD;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::rtdose::DoseInfo;
    use oxideviewer_core::rtplan::ReferenceSource;
    use oxideviewer_core::study::{InstanceMeta, sort_instances};
    use oxideviewer_core::volume::VolumeBuilder;
    use oxideviewer_core::vrt::{MAX_STEPS, Mode, lut_sample};
    use serde_json::{Value, json};

    /// A series of `size` × `size` images of `pixel` mm at heights `z`,
    /// with `extra` attributes on every instance.
    fn series(size: u16, pixel: f64, z: &[f64], extra: Value) -> ImageStack {
        let mut instances: Vec<InstanceMeta> = z
            .iter()
            .enumerate()
            .map(|(k, &z)| {
                let mut attributes = json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": ["2"]},
                    "00080018": {"vr": "UI", "Value": [format!("2.{k}")]},
                    "00080060": {"vr": "CS", "Value": ["CT"]},
                    "00280010": {"vr": "US", "Value": [size]},
                    "00280011": {"vr": "US", "Value": [size]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": [0.0, 0.0, z]},
                    "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                    "00280030": {"vr": "DS", "Value": [pixel, pixel]}
                });
                if let (Some(a), Some(e)) = (attributes.as_object_mut(), extra.as_object()) {
                    a.extend(e.clone());
                }
                InstanceMeta::from_json(&DicomJson::from_value(attributes).unwrap()).unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    /// `n` slices every `step` mm from z = 0.
    fn heights(n: usize, step: f64) -> Vec<f64> {
        (0..n).map(|k| k as f64 * step).collect()
    }

    /// The volume of `stack` reduced by `factors`, every voxel 0.
    fn volume(stack: &ImageStack, factors: [u32; 3]) -> Volume {
        let mut builder =
            VolumeBuilder::for_frames_reduced(stack, 0..stack.len(), factors, 64 << 20).unwrap();
        let size = stack
            .meta(0)
            .pixel
            .as_ref()
            .map_or(0, |p| usize::from(p.columns) * usize::from(p.rows));
        for k in 0..stack.len() {
            assert!(builder.insert(k, &vec![0.0; size]));
        }
        builder.finish().unwrap()
    }

    /// A volume of `n` slices of 4 × 4 pixels (1 mm), the image axes along
    /// `iop` (row direction then column direction), slices every 4 mm
    /// along `step` from the origin `from`.
    fn oriented(iop: [f64; 6], from: [f64; 3], step: [f64; 3], n: usize) -> Volume {
        let mut instances: Vec<InstanceMeta> = (0..n)
            .map(|k| {
                let at: Vec<f64> = (0..3).map(|a| from[a] + step[a] * 4.0 * k as f64).collect();
                let attributes = json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": ["2"]},
                    "00080018": {"vr": "UI", "Value": [format!("2.{k}")]},
                    "00080060": {"vr": "CS", "Value": ["CT"]},
                    "00280010": {"vr": "US", "Value": [4]},
                    "00280011": {"vr": "US", "Value": [4]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": at},
                    "00200037": {"vr": "DS", "Value": iop},
                    "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                });
                InstanceMeta::from_json(&DicomJson::from_value(attributes).unwrap()).unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        let stack = ImageStack::from_series(instances);
        volume(&stack, [1, 1, 1])
    }

    #[test]
    fn crop_labels_of_axial_and_sagittal_volumes() {
        let axial = oriented([1., 0., 0., 0., 1., 0.], [0., 0., 0.], [0., 0., 1.], 4);
        assert_eq!(
            crop_axis_labels(&axial),
            [("R", "L"), ("A", "P"), ("F", "H")]
        );
        // The seed's sagittal series: columns towards posterior, rows towards
        // the feet. Its image axes (0, 1, 0) × (0, 0, −1) make the stack's
        // normal point to the patient's right, so the volume's slices are
        // sorted from the left (+x) to the right although x = −64 + 4k: the
        // slice axis of the volume reads L → R.
        let sagittal = oriented(
            [0., 1., 0., 0., 0., -1.],
            [-64., -128., 127.],
            [1., 0., 0.],
            4,
        );
        assert_eq!(sagittal.normal.x, -1.0);
        assert_eq!(
            sagittal.origin.x, -52.0,
            "slice 0 is the last one stored (x = −64 + 12)"
        );
        assert_eq!(
            crop_axis_labels(&sagittal),
            [("A", "P"), ("H", "F"), ("L", "R")]
        );
    }

    #[test]
    fn ct_volumes_open() {
        let ct = series(8, 1.0, &heights(4, 2.0), json!({}));
        assert_eq!(can_open_vrt(&ct, "CT"), Ok(()));
        assert_eq!(can_open_vrt(&ct, " ct "), Ok(()));
    }

    #[test]
    fn localizer_is_refused() {
        set_lang(Lang::Fr);
        let scout = series(
            8,
            1.0,
            &heights(4, 2.0),
            json!({"00080008": {"vr": "CS", "Value": ["ORIGINAL", "PRIMARY", "LOCALIZER"]}}),
        );
        let refusal = can_open_vrt(&scout, "CT").unwrap_err();
        assert_eq!(refusal, VrtRefusal::Localizer);
        assert!(refusal.message().starts_with("3D indisponible"));
    }

    #[test]
    fn localizer_stored_before_the_slices_is_set_apart() {
        // The reference image a scanner stores first in an MPR series: coronal,
        // flagged LOCALIZER, before the axial slices.
        let mut stack = series(
            8,
            1.0,
            &heights(4, 2.0),
            json!({"00080008": {"vr": "CS", "Value": ["DERIVED", "PRIMARY", "AXIAL", "CT_SOM5 MPR"]}}),
        );
        let localizer = series(
            8,
            1.0,
            &[3.0],
            json!({
                "00080018": {"vr": "UI", "Value": ["loc"]},
                "00080008": {"vr": "CS", "Value": ["DERIVED", "PRIMARY", "LOCALIZER", "CT_SOM5 MPR"]},
                "00200032": {"vr": "DS", "Value": [0.0, 4.0, 8.0]},
                "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 0, -1]}
            }),
        );
        let mut instances = localizer.instances;
        instances.append(&mut stack.instances);
        sort_instances(&mut instances);
        stack = ImageStack::from_series(instances);
        assert_eq!(stack.len(), 4);
        assert_eq!(stack.localizers.len(), 1);
        assert_eq!(can_open_vrt(&stack, "CT"), Ok(()));
    }

    #[test]
    fn slides_are_refused() {
        let slide = series(
            8,
            1.0,
            &heights(4, 2.0),
            json!({"00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.6"]}}),
        );
        assert_eq!(can_open_vrt(&slide, "SM").unwrap_err(), VrtRefusal::Slide);
    }

    #[test]
    fn irregular_series_is_refused() {
        set_lang(Lang::Fr);
        let gap = series(8, 1.0, &[0.0, 2.0, 5.0, 6.0], json!({}));
        let refusal = can_open_vrt(&gap, "CT").unwrap_err();
        let VrtRefusal::NotVolume(why) = &refusal else {
            panic!("{refusal:?}");
        };
        assert!(why.contains("irrégulier"), "{why}");
        assert_eq!(refusal.message(), format!("3D indisponible : {why}"));
        let two = series(8, 1.0, &heights(2, 2.0), json!({}));
        assert!(matches!(
            can_open_vrt(&two, "CT"),
            Err(VrtRefusal::NotVolume(_))
        ));
    }

    #[test]
    fn crosshair_is_marked_in_its_own_space_and_volume_only() {
        // Voxel centres at x, y ∈ 0..8 mm and z = 0, 2, 4, 6 mm.
        let volume = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let at = |x: f64, z: f64, space: Option<&str>| Crosshair {
            point: Vec3::new(x, 3.0, z),
            space: space.map(str::to_owned),
        };
        assert!(marks_crosshair(
            &volume,
            Some("1.2"),
            &at(3.0, 3.0, Some("1.2"))
        ));
        // Half a voxel beyond the outer centres is still in it.
        assert!(marks_crosshair(
            &volume,
            Some("1.2"),
            &at(7.4, 6.9, Some("1.2"))
        ));
        assert!(!marks_crosshair(
            &volume,
            Some("1.2"),
            &at(7.6, 3.0, Some("1.2"))
        ));
        assert!(!marks_crosshair(
            &volume,
            Some("1.2"),
            &at(3.0, -1.1, Some("1.2"))
        ));
        // Another frame of reference, or an unknown one.
        assert!(!marks_crosshair(
            &volume,
            Some("1.2"),
            &at(3.0, 3.0, Some("1.3"))
        ));
        assert!(!marks_crosshair(&volume, Some("1.2"), &at(3.0, 3.0, None)));
        assert!(!marks_crosshair(&volume, None, &at(3.0, 3.0, None)));
    }

    #[test]
    fn only_series_larger_than_the_frame_cache_count_as_too_large() {
        // 512 × 512 frames decode to 1 MiB each: 1024 fit in the 1 GiB cache.
        let fits = series(512, 0.5, &heights(1024, 1.0), json!({}));
        let exceeds = series(512, 0.5, &heights(1025, 1.0), json!({}));
        assert!(!crate::data::larger_than_cache(&fits));
        assert!(crate::data::larger_than_cache(&exceeds));
        // A series larger than the cache never fits the MPR budget either, so
        // a built 3D cell may stop downloading it without starving « MPR ».
        assert!(matches!(
            mpr_and_3d(&exceeds, 512 << 20),
            MprAnd3d::VrtOnly(_)
        ));
    }

    #[test]
    fn mpr_and_3d_opens_the_3d_alone_beyond_the_mpr_budget() {
        set_lang(Lang::Fr);
        // 4 slices of 8 × 8 voxels of 4 bytes: 1024 bytes.
        let ct = series(8, 1.0, &heights(4, 2.0), json!({}));
        assert_eq!(can_open_vrt(&ct, "CT"), Ok(()));
        assert_eq!(mpr_and_3d(&ct, 1024), MprAnd3d::Both);
        let MprAnd3d::VrtOnly(why) = mpr_and_3d(&ct, 1023) else {
            panic!("the MPR should not hold 1024 bytes in 1023");
        };
        assert_eq!(why, "volume trop grand (1024 octets)");
        assert_eq!(
            vrt_only_message(&why),
            "MPR indisponible : volume trop grand (1024 octets) ; 3D seule."
        );
        set_lang(Lang::En);
        assert_eq!(vrt_only_message("x"), "MPR unavailable: x; 3D only.");
        set_lang(Lang::De);
        assert_eq!(vrt_only_message("x"), "MPR nicht verfügbar: x; nur 3D.");
        set_lang(Lang::Fr);
    }

    #[test]
    fn vrt_uid_round_trips() {
        assert_eq!(vrt_uid("1.2.3"), "vrt:1.2.3");
        assert_eq!(vrt_base(&vrt_uid("1.2.3")), Some("1.2.3"));
        assert_eq!(vrt_base("1.2.3"), None);
        assert_eq!(vrt_base("mpr:Axial:1.2.3"), None);
        assert_eq!(vrt_base("vrt:"), None);
    }

    #[test]
    fn keeps_3d_only_for_its_ct() {
        // The 3D of the reference series: kept.
        assert!(keeps_3d_for("ct", Some("vrt:ct")));
        // The 3D of another series, the 2D of the series, one of its MPR
        // planes, an empty cell: the reference series in 2D, as before.
        assert!(!keeps_3d_for("other", Some("vrt:ct")));
        assert!(!keeps_3d_for("ct", Some("ct")));
        assert!(!keeps_3d_for("ct", Some("mpr:Axial:ct")));
        assert!(!keeps_3d_for("ct", None));
        // Never on an empty reference.
        assert!(!keeps_3d_for("", Some("vrt:")));
    }

    #[test]
    fn vrt_state_is_a_signal_value() {
        fn signal_value<T: Clone + PartialEq + Send + Sync + 'static>() {}
        signal_value::<VrtState>();
        let state = VrtState::new("ct", Modality3d::Ct);
        assert_eq!(
            (state.base.as_str(), state.preset, state.camera),
            ("ct", "bone", None)
        );
        assert_eq!(
            (state.shift, state.opacity_scale, state.voi, state.crop),
            (0.0, 1.0, None, None)
        );
        assert!(state.shading);
        assert_eq!(state.quality, Quality::Normal);
    }

    #[test]
    fn params_follow_the_preset_shift_and_quality() {
        // 1 mm pixels, 2 mm slices: the finest spacing is 1 mm.
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        let bone = state.params(&in_3d(&v), false);
        assert_eq!(bone.mode, Mode::Composite);
        assert!(lut_sample(&bone.lut, 160.0)[3] > 0.0);
        state.shift = 100.0;
        let shifted = state.params(&in_3d(&v), false);
        // The first opaque point of « Os » (150 HU) moves to 250 HU, within
        // one entry of the table (6026 HU over 4096 entries).
        assert_eq!(lut_sample(&shifted.lut, 160.0)[3], 0.0);
        assert_eq!(lut_sample(&shifted.lut, 249.0)[3], 0.0);
        assert!(lut_sample(&shifted.lut, 250.0)[3] < 2e-3);
        assert!(lut_sample(&shifted.lut, 260.0)[3] > 0.0);
        assert_eq!(shifted.step_mm, 0.5);
        state.quality = Quality::Fine;
        assert_eq!(state.params(&in_3d(&v), false).step_mm, 0.25);
        assert_eq!(state.params(&in_3d(&v), true).step_mm, 0.5);
        state.quality = Quality::Fast;
        assert_eq!(state.params(&in_3d(&v), false).step_mm, 1.0);
        assert_eq!(state.params(&in_3d(&v), true).step_mm, 2.0);
        // Opacity scale, shading and crop reach the parameters.
        state.opacity_scale = 2.0;
        state.shading = false;
        let crop = CropBox {
            min: [1.0, 2.0, 3.0],
            max: [4.0, 5.0, 6.0],
        };
        state.crop = Some(crop);
        let p = state.params(&in_3d(&v), false);
        assert!(
            (lut_sample(&p.lut, 400.0)[3] - 2.0 * lut_sample(&shifted.lut, 400.0)[3]).abs() < 1e-6
        );
        assert!(!p.shading.enabled);
        assert_eq!(p.crop, crop);
        assert_eq!(bone.crop, CropBox::full(&v));
        assert!(bone.jitter);
    }

    #[test]
    fn step_is_long_enough_to_cross_the_volume() {
        // 0.1 mm pixels, three slices 500 mm apart: a ray may cross 1.5 m.
        let v = volume(&series(4, 0.1, &heights(3, 500.0), json!({})), [1, 1, 1]);
        let corners = v.corners();
        let diagonal = (corners[7] - corners[0]).norm();
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.quality = Quality::Fine;
        let step = f64::from(state.params(&in_3d(&v), false).step_mm);
        assert!(step > 0.25 * v.min_spacing());
        assert!(step * (MAX_STEPS - 1) as f64 >= diagonal * (1.0 - 1e-6));
    }

    #[test]
    fn presets_bring_their_shading_and_window() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.shift = 50.0;
        state.opacity_scale = 0.5;
        state.select_preset("lung");
        assert_eq!(state.preset, "lung");
        assert!(!state.shading);
        assert!(!state.params(&in_3d(&v), false).shading.enabled);
        assert_eq!((state.shift, state.opacity_scale), (0.0, 1.0));
        state.select_preset("mip");
        let p = state.params(&in_3d(&v), false);
        assert_eq!(p.mode, Mode::Mip);
        assert_eq!((p.voi.center, p.voi.width), (40.0, 400.0));
        assert!(state.shading);
    }

    #[test]
    fn resets_split_the_view_from_the_settings() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let camera = Camera3D::view(View::Left, &v, (100.0, 100.0));
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.camera = Some(camera);
        state.select_preset("skin");
        state.shift = 20.0;
        state.quality = Quality::Fine;
        state.crop = Some(CropBox::full(&v));
        let mut settings = state.clone();
        settings.reset_settings();
        assert_eq!(
            settings,
            VrtState {
                camera: Some(camera),
                ..VrtState::new("ct", Modality3d::Ct)
            }
        );
        let mut view = state.clone();
        view.reset_view();
        assert_eq!(
            view,
            VrtState {
                camera: None,
                ..state.clone()
            }
        );
        state.reset();
        assert_eq!(state, VrtState::new("ct", Modality3d::Ct));
    }

    #[test]
    fn tf_drag_shifts_and_scales() {
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.apply_tf_drag(100.0, 0.0, None);
        assert_eq!((state.shift, state.opacity_scale), (100.0, 1.0));
        state.apply_tf_drag(0.0, -100.0, None);
        assert_eq!((state.shift, state.opacity_scale), (100.0, 2.0));
        // Bounded at 200 %, and at 0.
        state.apply_tf_drag(0.0, -100.0, None);
        assert_eq!(state.opacity_scale, 2.0);
        state.apply_tf_drag(0.0, 300.0, None);
        assert_eq!(state.opacity_scale, 0.0);
        // The shift stays within the slider's ± 1000 HU.
        state.apply_tf_drag(5000.0, 0.0, None);
        assert_eq!(state.shift, 1000.0);
        assert_eq!(state.voi, None);
    }

    #[test]
    fn mip_drag_sets_the_window() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.select_preset("mip");
        // 400 HU wide: 512 px move the window by its width.
        state.apply_tf_drag(256.0, 128.0, None);
        let window = VoiWindow {
            center: 140.0,
            width: 600.0,
            function: VoiFunction::Linear,
        };
        assert_eq!(state.voi, Some(window));
        assert_eq!((state.shift, state.opacity_scale), (0.0, 1.0));
        assert_eq!(state.params(&in_3d(&v), false).voi, window);
        // The shift moves the window too.
        state.shift = 100.0;
        assert_eq!(state.params(&in_3d(&v), false).voi.center, 240.0);
        state.apply_tf_drag(0.0, 512.0 * 400.0 / 600.0, None);
        assert!((state.params(&in_3d(&v), false).voi.center - 640.0).abs() < 1e-9);
        assert_eq!(state.shift, 100.0);
    }

    #[test]
    fn drr_params() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.select_preset("drr");
        let p = state.params(&in_3d(&v), false);
        assert_eq!(p.mode, Mode::Drr);
        assert_eq!(
            (p.voi.center, p.voi.width, p.drr_shift),
            (200.0, 400.0, 0.0)
        );
        // The shift is the attenuation threshold of the DRR's weight, in HU: never added to
        // its window, in mm of water.
        state.shift = 300.0;
        let p = state.params(&in_3d(&v), false);
        assert_eq!(p.drr_shift, 300.0);
        assert_eq!((p.voi.center, p.voi.width), (200.0, 400.0));
        // The « 3D » tab shows the window drawn: in mm of water, without the shift.
        assert_eq!(state.shown_window(None), Some(p.voi));
        state.select_preset("bone");
        assert_eq!(state.shown_window(None), None);
        state.select_preset("drr");
        state.shift = 300.0;
        // Another preset brings the shift back to 0, and the other modes never read it.
        state.select_preset("mip");
        state.shift = 300.0;
        let p = state.params(&in_3d(&v), false);
        assert_eq!((p.drr_shift, p.voi.center), (0.0, 340.0));
    }

    #[test]
    fn drr_drag_is_a_window() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.select_preset("drr");
        state.shift = 300.0;
        // Window/level as the MIP (400 mm wide: 512 px add its width), the shift untouched and
        // still out of the window.
        state.apply_tf_drag(512.0, 0.0, None);
        let window = VoiWindow {
            center: 200.0,
            width: 800.0,
            function: VoiFunction::Linear,
        };
        assert_eq!(state.voi, Some(window));
        assert_eq!((state.shift, state.opacity_scale), (300.0, 1.0));
        assert_eq!(state.params(&in_3d(&v), false).voi, window);
        state.apply_tf_drag(0.0, 256.0, None);
        assert_eq!(state.params(&in_3d(&v), false).voi.center, 600.0);
        assert_eq!(state.params(&in_3d(&v), false).drr_shift, 300.0);
    }

    #[test]
    fn drr_keys() {
        set_lang(Lang::Fr);
        assert_eq!(mode_key(Mode::Drr), "drr");
        assert_eq!(preset_label("drr"), "DRR");
        set_lang(Lang::En);
        assert_eq!(preset_label("drr"), "DRR");
        set_lang(Lang::Fr);
    }

    #[test]
    fn menus_offer_the_drr_once_the_gpu_draws_it() {
        let offered: Vec<&str> = menu_presets(Modality3d::Ct).iter().map(|p| p.id).collect();
        let all: Vec<&str> = oxideviewer_core::vrt::presets()
            .iter()
            .map(|p| p.id)
            .collect();
        let expected: Vec<&str> = all
            .iter()
            .copied()
            .filter(|id| DRR_DRAWN || *id != "drr")
            .collect();
        assert_eq!(offered, expected);
        assert_eq!(offered.len(), if DRR_DRAWN { 9 } else { 8 });
        assert!(offered.contains(&DEFAULT_PRESET));
        // The shader draws it: « DRR » after « MinIP ».
        assert_eq!(offered[offered.len() - 2..], ["minip", "drr"]);
    }

    /// What `key` does in a 3D cell with the default keys.
    fn key_action(key: &str) -> Option<VrtKey> {
        crate::keymap::Keymap::default()
            .action(crate::keymap::KeyContext::Volume, key)
            .and_then(vrt_key)
    }

    /// What `key` does in a beam's-eye view with the default keys.
    fn bev(key: &str) -> Option<BevKey> {
        bev_key(
            key,
            crate::keymap::Keymap::default().action(crate::keymap::KeyContext::Volume, key),
        )
    }

    #[test]
    fn keys_map_to_actions() {
        assert_eq!(key_action("r"), Some(VrtKey::Reset));
        assert_eq!(key_action("R"), Some(VrtKey::Reset));
        let turn = 15f64.to_radians();
        assert_eq!(key_action("ArrowLeft"), Some(VrtKey::Rotate(-turn, 0.0)));
        assert_eq!(key_action("ArrowRight"), Some(VrtKey::Rotate(turn, 0.0)));
        assert_eq!(key_action("ArrowUp"), Some(VrtKey::Rotate(0.0, -turn)));
        assert_eq!(key_action("ArrowDown"), Some(VrtKey::Rotate(0.0, turn)));
        let views = [
            View::Anterior,
            View::Posterior,
            View::Right,
            View::Left,
            View::Head,
            View::Feet,
        ];
        for (k, view) in views.into_iter().enumerate() {
            assert_eq!(key_action(&(k + 1).to_string()), Some(VrtKey::View(view)));
        }
        assert_eq!(key_action("x"), None);
        assert_eq!(key_action("7"), None);
    }

    #[test]
    fn vrt_keys_follow_actions() {
        assert_eq!(vrt_key(KeyAction::View(3)), Some(VrtKey::View(View::Right)));
        assert_eq!(vrt_key(KeyAction::View(7)), None);
        assert_eq!(vrt_key(KeyAction::NextSlice), None);
        // A view moved to another key follows it, in the beam's-eye view too.
        let mut km = crate::keymap::Keymap::default();
        km.assign(KeyAction::View(1), "a", false).unwrap();
        km.assign(KeyAction::BeamView, "q", false).unwrap();
        let ctx = crate::keymap::KeyContext::Volume;
        assert_eq!(
            km.action(ctx, "a").and_then(vrt_key),
            Some(VrtKey::View(View::Anterior))
        );
        assert_eq!(km.action(ctx, "1"), None);
        assert_eq!(bev_key("q", km.action(ctx, "q")), Some(BevKey::Leave));
        assert_eq!(bev_key("b", km.action(ctx, "b")), None);
        // The beam's-eye view's own keys stay.
        assert_eq!(
            bev_key("ArrowLeft", km.action(ctx, "ArrowLeft")),
            Some(BevKey::Point(-1))
        );
    }

    #[test]
    fn cell_source_of_3d_and_mpr_cells() {
        assert_eq!(cell_source("vrt:1.2.3"), "1.2.3");
        assert_eq!(cell_source("mpr:Axial:1.2.3"), "1.2.3");
        assert_eq!(cell_source("1.2.3"), "1.2.3");
    }

    #[test]
    fn keys_turn_reset_and_switch_views() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        // No camera before the first drawing: nothing to turn.
        state.apply_key(VrtKey::View(View::Left));
        state.apply_key(VrtKey::Rotate(1.0, 0.0));
        assert_eq!(state.camera, None);
        state.camera = Some(Camera3D::view(View::Anterior, &v, (100.0, 50.0)));
        state.apply_key(VrtKey::View(View::Left));
        let left = Camera3D::view(View::Left, &v, (100.0, 50.0));
        assert_eq!(state.camera.unwrap().rotation, left.rotation);
        // A quarter turn of the left arrow from the anterior view, as a drag
        // of half the width to the left: the left view.
        state.apply_key(VrtKey::View(View::Anterior));
        state.apply_key(VrtKey::Rotate(-std::f64::consts::FRAC_PI_2, 0.0));
        let turned = state.camera.unwrap().rotation;
        for (a, b) in turned.iter().zip(left.rotation.iter()) {
            assert!((*a - *b).norm() < 1e-12, "{turned:?}");
        }
        state.select_preset("mip");
        state.apply_key(VrtKey::Reset);
        assert_eq!(state, VrtState::new("ct", Modality3d::Ct));
        // Arrows and views turn the view (fast images), the reset does not.
        let turning: Vec<bool> = ["ArrowLeft", "ArrowDown", "1", "6", "r"]
            .into_iter()
            .map(|k| key_action(k).is_some_and(VrtKey::turns_view))
            .collect();
        assert_eq!(turning, [true, true, true, true, false]);
    }

    /// Frame of beam `index` of the seed's plan at control point `point`.
    fn seed_frame(index: usize, point: usize) -> BeamFrame {
        let plan = crate::plans::tests::seed_plan();
        oxideviewer_core::rtplan::beam_frame(&plan, &plan.beams[index], point).unwrap()
    }

    #[track_caller]
    fn assert_near(a: Vec3, b: Vec3, tolerance: f64) {
        assert!((a - b).norm() <= tolerance, "{a:?} ≠ {b:?} (± {tolerance})");
    }

    #[test]
    fn enter_and_leave_bev() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let left = Camera3D::view(View::Left, &v, (100.0, 100.0));
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.camera = Some(left);
        state.enter_bev("plan", Some(1));
        assert_eq!(
            state.bev,
            Some(BevView {
                plan: "plan".into(),
                beam: Some(1)
            })
        );
        assert_eq!(state.before_bev, Some(left));
        // The cell draws the beam's eye; another beam keeps the camera from before.
        let ap = seed_frame(0, 0);
        state.camera = Some(bev_camera(None, &ap, 100.0, (100.0, 100.0)));
        state.enter_bev("plan", Some(2));
        assert_eq!(state.bev.as_ref().map(|b| b.beam), Some(Some(2)));
        assert_eq!(state.before_bev, Some(left));
        state.leave_bev();
        assert_eq!(
            (state.camera, state.bev.clone(), state.before_bev),
            (Some(left), None, None)
        );
        // Leaving again changes nothing.
        state.leave_bev();
        assert_eq!(state.camera, Some(left));
        // Entered before the first drawing: back to the default view.
        let mut fresh = VrtState::new("ct", Modality3d::Ct);
        fresh.enter_bev("plan", None);
        fresh.camera = Some(bev_camera(None, &ap, 100.0, (100.0, 100.0)));
        fresh.leave_bev();
        assert_eq!(fresh, VrtState::new("ct", Modality3d::Ct));
        // A standard view leaves the beam's eye first: never a perspective one.
        state.enter_bev("plan", Some(1));
        state.camera = Some(bev_camera(None, &ap, 100.0, (100.0, 100.0)));
        state.apply_key(VrtKey::View(View::Anterior));
        assert_eq!(state.bev, None);
        let camera = state.camera.unwrap();
        assert_eq!(camera.eye, None);
        assert_eq!(
            camera.rotation,
            Camera3D::view(View::Anterior, &v, (1.0, 1.0)).rotation
        );
    }

    #[test]
    fn view_key_after_a_bev_entered_before_the_first_drawing() {
        let size = (100.0, 100.0);
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let ap = seed_frame(0, 0);
        // Entered from a 2D cell: no camera from before; the first drawing
        // gives the beam's eye.
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.enter_bev("plan", Some(1));
        assert_eq!(state.before_bev, None);
        let mut beam_eye = bev_camera(None, &ap, 100.0, size);
        beam_eye.zoom_at(1.5, (50.0, 50.0), size);
        state.camera = Some(beam_eye);
        // A view key: out of it, to that view (not the default anterior one),
        // orthographic, target and zoom of the beam's eye.
        state.apply_key(VrtKey::View(View::Right));
        assert_eq!((state.bev.clone(), state.before_bev), (None, None));
        let camera = state.camera.unwrap();
        assert_eq!(camera.eye, None);
        assert_eq!(
            camera.rotation,
            Camera3D::view(View::Right, &v, size).rotation
        );
        assert_eq!(
            (camera.target, camera.scale, camera.fit),
            (beam_eye.target, beam_eye.scale, beam_eye.fit)
        );
        // The next drawing fits it to the volume, the zoom kept.
        let mut fitted = camera;
        assert!(refit(&mut fitted, &v, size));
        assert!((fitted.scale / fitted.fit - 1.5).abs() < 1e-12);
        // The cell's view buttons do the same (`show_view`).
        let mut buttons = VrtState::new("ct", Modality3d::Ct);
        buttons.enter_bev("plan", Some(1));
        buttons.camera = Some(beam_eye);
        buttons.show_view(View::Right);
        assert_eq!(buttons, state);
        // With a camera from before: that one, turned to the view.
        let left = Camera3D::view(View::Left, &v, size);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.camera = Some(left);
        state.enter_bev("plan", Some(1));
        state.camera = Some(beam_eye);
        state.show_view(View::Head);
        let mut expected = left;
        expected.set_view(View::Head);
        assert_eq!((state.camera, state.bev.clone()), (Some(expected), None));
        // Neither a camera nor a drawing yet: out of the beam's eye, nothing to turn.
        let mut early = VrtState::new("ct", Modality3d::Ct);
        early.enter_bev("plan", Some(1));
        early.show_view(View::Right);
        assert_eq!(early, VrtState::new("ct", Modality3d::Ct));
        // Out of a beam's-eye view: the view of the orbit camera.
        let mut orbit = VrtState::new("ct", Modality3d::Ct);
        orbit.camera = Some(left);
        orbit.show_view(View::Feet);
        let mut feet = left;
        feet.set_view(View::Feet);
        assert_eq!(orbit.camera, Some(feet));
    }

    #[test]
    fn bev_follows_the_chosen_beam() {
        let view = |plan: &str, beam: i32| BevView {
            plan: plan.into(),
            beam: Some(beam),
        };
        let chosen = |plan: &str, beam: i32| (plan.to_owned(), Some(beam));
        let ap = view("plan", 1);
        let all = |_: &BevView| true;
        // Another beam chosen: the view turns to it.
        assert_eq!(
            bev_after_selection(Some(&ap), Some(&chosen("plan", 2)), all),
            Some(view("plan", 2))
        );
        assert_eq!(
            bev_after_selection(Some(&ap), Some(&chosen("other", 1)), all),
            Some(view("other", 1))
        );
        // The same beam, no view, nothing chosen: nothing to do.
        assert_eq!(
            bev_after_selection(Some(&ap), Some(&chosen("plan", 1)), all),
            None
        );
        assert_eq!(
            bev_after_selection(None, Some(&chosen("plan", 2)), all),
            None
        );
        assert_eq!(bev_after_selection(Some(&ap), None, all), None);
        // A beam that cannot be looked from (ion, another frame…): the view stays.
        let only_ap = |v: &BevView| v.beam == Some(1);
        assert_eq!(
            bev_after_selection(Some(&view("plan", 3)), Some(&chosen("plan", 2)), only_ap),
            None
        );
    }

    #[test]
    fn reset_leaves_bev() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.camera = Some(Camera3D::view(View::Left, &v, (100.0, 100.0)));
        state.enter_bev("plan", Some(1));
        state.camera = Some(bev_camera(None, &seed_frame(0, 0), 100.0, (100.0, 100.0)));
        // The settings alone keep the view, beam's eye included.
        let mut settings = state.clone();
        settings.reset_settings();
        assert_eq!(
            (settings.camera, settings.bev.clone(), settings.before_bev),
            (state.camera, state.bev.clone(), state.before_bev)
        );
        let mut view = state.clone();
        view.reset_view();
        assert_eq!((view.camera, view.bev, view.before_bev), (None, None, None));
        state.apply_key(VrtKey::Reset);
        assert_eq!(state, VrtState::new("ct", Modality3d::Ct));
    }

    #[test]
    fn select_preset_keeps_bev() {
        let mut state = VrtState::new("ct", Modality3d::Ct);
        state.enter_bev("plan", Some(1));
        let camera = bev_camera(None, &seed_frame(0, 0), 100.0, (100.0, 100.0));
        state.camera = Some(camera);
        state.select_preset("mip");
        assert_eq!(state.bev.as_ref().map(|b| b.beam), Some(Some(1)));
        assert_eq!(state.camera, Some(camera));
    }

    #[test]
    fn bev_camera_keeps_zoom_and_pan() {
        let size = (512.0, 512.0);
        let first = seed_frame(2, 0);
        let mut camera = bev_camera(None, &first, 100.0, size);
        assert_eq!(camera, Camera3D::beam_eye(&first, 100.0, size));
        // Zoom × 2 at the centre, then the target 10 mm to the right.
        camera.zoom_at(2.0, (256.0, 256.0), size);
        let right = camera.rotation[0];
        camera.target = camera.target + right.scale(10.0);
        // The arc's point 18 (gantry 0): the eye of AP, the same zoom and offset.
        let middle = seed_frame(2, 18);
        let next = bev_camera(Some(&camera), &middle, 100.0, size);
        assert_near(next.eye.unwrap(), Vec3::new(0.0, -1000.0, 64.0), 1e-6);
        assert_eq!(
            next.rotation,
            [middle.axes.gantry_x, middle.axes.gantry_y, middle.axes.z]
        );
        assert!((next.scale / next.fit - 2.0).abs() < 1e-9);
        assert!((next.fit - 512.0 / 200.0).abs() < 1e-12);
        let offset = next.target - middle.isocenter;
        assert!((offset.dot(next.rotation[0]) - 10.0).abs() < 1e-9);
        assert!(offset.dot(next.rotation[1]).abs() < 1e-9);
        assert!(offset.dot(next.rotation[2]).abs() < 1e-9);
        // From an orthographic camera: the beam's eye as it is.
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut ortho = Camera3D::view(View::Left, &v, size);
        ortho.scale *= 3.0;
        assert_eq!(
            bev_camera(Some(&ortho), &middle, 100.0, size),
            Camera3D::beam_eye(&middle, 100.0, size)
        );
    }

    #[test]
    fn recentre_keeps_zoom_rotation_and_projection() {
        let size = (300.0, 200.0);
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        // Orthographic, turned, zoomed off centre: the target is the point,
        // the rest as it was, the point at the centre of the canvas.
        let mut ortho = Camera3D::view(View::Left, &v, size);
        ortho.rotate(40.0, -25.0, size);
        ortho.zoom_at(1.7, (40.0, 30.0), size);
        let before = ortho;
        let point = Vec3::new(12.0, -30.0, 64.0);
        assert!(recentre(&mut ortho, point));
        assert_eq!(ortho.target, point);
        assert_eq!(
            (ortho.rotation, ortho.scale, ortho.fit, ortho.eye),
            (before.rotation, before.scale, before.fit, None)
        );
        let (x, y, depth) = ortho.project(point, size);
        assert!((x - 150.0).abs() < 1e-9 && (y - 100.0).abs() < 1e-9 && depth.abs() < 1e-9);
        // Already there: nothing changes.
        assert!(!recentre(&mut ortho, point));
        // In perspective: the eye, axes and zoom kept, the target moved in
        // its image plane, the point on the central ray.
        let mut beam = bev_camera(None, &seed_frame(0, 0), 100.0, size);
        beam.zoom_at(2.0, (60.0, 50.0), size);
        let before = beam;
        let point = Vec3::new(20.0, 10.0, 80.0);
        assert!(recentre(&mut beam, point));
        assert_eq!(
            (beam.eye, beam.rotation, beam.scale, beam.fit),
            (before.eye, before.rotation, before.scale, before.fit)
        );
        assert!((beam.target - before.target).dot(beam.rotation[2]).abs() < 1e-9);
        let (x, y, _) = beam.project(point, size);
        assert!(
            (x - 150.0).abs() < 1e-6 && (y - 100.0).abs() < 1e-6,
            "{x}, {y}"
        );
        // Behind the eye, or not a number: nothing.
        let eye = beam.eye.unwrap();
        let behind = eye + beam.rotation[2].scale(10.0);
        assert!(!recentre(&mut beam, behind));
        assert!(!recentre(&mut beam, Vec3::new(f64::NAN, 0.0, 0.0)));
        assert!(!recentre(&mut ortho, Vec3::new(0.0, f64::INFINITY, 0.0)));
        // The state: its camera recentred; none yet (before the first
        // drawing), nothing to recentre.
        let mut state = VrtState::new("ct", Modality3d::Ct);
        assert!(!state.recentre(point));
        assert_eq!(state, VrtState::new("ct", Modality3d::Ct));
        state.camera = Some(Camera3D::view(View::Anterior, &v, size));
        assert!(state.recentre(point));
        assert_eq!(state.camera.map(|c| c.target), Some(point));
    }

    #[test]
    fn is_bev_of_compares_the_eye_and_the_axes() {
        let size = (512.0, 512.0);
        let (ap, lat) = (seed_frame(0, 0), seed_frame(1, 0));
        let mut camera = bev_camera(None, &ap, 100.0, size);
        assert!(is_bev_of(&camera, &ap));
        assert!(!is_bev_of(&camera, &lat));
        // Zoomed and panned: still the beam's eye of AP.
        camera.zoom_at(1.5, (100.0, 300.0), size);
        camera.pan(20.0, -5.0);
        assert!(is_bev_of(&camera, &ap));
        // The arc's point 18 looks from AP's source along AP's axes.
        assert!(is_bev_of(&camera, &seed_frame(2, 18)));
        assert!(!is_bev_of(&camera, &seed_frame(2, 0)));
        let mut moved = camera;
        moved.eye = Some(ap.source + Vec3::new(1e-6, 0.0, 0.0));
        assert!(!is_bev_of(&moved, &ap));
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        assert!(!is_bev_of(&Camera3D::view(View::Anterior, &v, size), &ap));
    }

    #[test]
    fn resize_in_bev_keeps_the_field_fit() {
        let ap = seed_frame(0, 0);
        let mut camera = bev_camera(None, &ap, 100.0, (512.0, 512.0));
        camera.zoom_at(1.5, (256.0, 256.0), (512.0, 512.0));
        let target = camera.target;
        assert!(!refit_bev(&mut camera, 100.0, (512.0, 512.0)));
        // A canvas twice as large: the field's fit, not the volume's, the zoom kept.
        assert!(refit_bev(&mut camera, 100.0, (1024.0, 1300.0)));
        assert!((camera.fit - 1024.0 / 200.0).abs() < 1e-12);
        assert!((camera.scale / camera.fit - 1.5).abs() < 1e-12);
        assert_eq!((camera.target, camera.eye), (target, Some(ap.source)));
        assert!(!refit_bev(&mut camera, 100.0, (1024.0, 1300.0)));
        // An empty canvas keeps the camera; a half width that is not a number: the smallest.
        assert!(!refit_bev(&mut camera, 100.0, (0.0, 0.0)));
        assert!((camera.fit - 1024.0 / 200.0).abs() < 1e-12);
        assert!(!refit_bev(&mut camera, f64::NAN, (1024.0, 1300.0)));
    }

    #[test]
    fn bev_keys() {
        assert_eq!(bev("ArrowLeft"), Some(BevKey::Point(-1)));
        assert_eq!(bev("ArrowRight"), Some(BevKey::Point(1)));
        assert_eq!(bev("ArrowUp"), Some(BevKey::Beam(-1)));
        assert_eq!(bev("ArrowDown"), Some(BevKey::Beam(1)));
        for key in ["Escape", "b", "B"] {
            assert_eq!(bev(key), Some(BevKey::Leave), "{key}");
        }
        let views = [
            View::Anterior,
            View::Posterior,
            View::Right,
            View::Left,
            View::Head,
            View::Feet,
        ];
        for (k, view) in views.into_iter().enumerate() {
            assert_eq!(bev(&(k + 1).to_string()), Some(BevKey::LeaveTo(view)));
        }
        // Everything else goes on to `vrt_key` (`R` leaves and resets).
        for key in ["r", "R", "x", "7", "v"] {
            assert_eq!(bev(key), None, "{key}");
        }
    }

    #[test]
    fn refit_keeps_the_zoom_on_a_new_size() {
        let v = volume(&series(8, 1.0, &heights(4, 2.0), json!({})), [1, 1, 1]);
        let mut camera = Camera3D::view(View::Anterior, &v, (200.0, 100.0));
        let fit = camera.fit;
        camera.scale *= 2.0;
        assert!(!refit(&mut camera, &v, (200.0, 100.0)));
        // Twice the smaller side: the fit doubles, the zoom stays × 2.
        assert!(refit(&mut camera, &v, (400.0, 200.0)));
        assert!((camera.fit - 2.0 * fit).abs() < 1e-12);
        assert!((camera.scale - 4.0 * fit).abs() < 1e-12);
        assert!(!refit(&mut camera, &v, (400.0, 200.0)));
        // An empty canvas keeps the camera.
        assert!(!refit(&mut camera, &v, (0.0, 0.0)));
        assert!((camera.scale - 4.0 * fit).abs() < 1e-12);
    }

    #[test]
    fn every_preset_has_a_label() {
        set_lang(Lang::Fr);
        for p in oxideviewer_core::vrt::presets() {
            assert_eq!(preset_label(p.id), p.name, "{}", p.id);
        }
        assert_eq!(mode_key(Mode::Composite), "composite");
        assert_eq!(mode_key(Mode::MinIp), "minip");
    }

    #[test]
    fn reduced_volumes_say_so() {
        set_lang(Lang::Fr);
        let stack = series(8, 0.7, &heights(5, 1.25), json!({}));
        let reduced = VrtVolume::new(volume(&stack, [2, 2, 1]), &stack, 0..5);
        assert_eq!(
            reduced_text(&reduced).as_deref(),
            Some("Volume réduit : 4 × 4 × 5, voxels de 1.4 × 1.4 × 1.25 mm")
        );
        let native = VrtVolume::new(volume(&stack, [1, 1, 1]), &stack, 0..5);
        assert_eq!(reduced_text(&native), None);
    }

    #[test]
    fn vrt_volumes_released_with_their_cell() {
        let volumes = VrtVolumes::new();
        let loading = || OverlayVolumeState::Loading {
            loaded: 3,
            total: 64,
        };
        volumes.insert_state(OverlayKey::series("ct"), loading());
        volumes.insert_state(OverlayKey::series("other"), loading());
        assert_eq!(volumes.state("ct"), Some(loading()));
        volumes.retain(&["other".to_owned()]);
        assert_eq!(volumes.state("ct"), None);
        assert_eq!(volumes.state("other"), Some(loading()));
        volumes.retain(&[]);
        assert_eq!(volumes.state("other"), None);
    }

    fn pet_volume(suv: bool) -> PetVolume {
        use oxideviewer_core::pet::{DisplayUnit, PetScale, ScanReference, SuvFactor};
        let s = series(4, 4.0, &heights(3, 4.0), json!({}));
        let mut pet = PetVolume::new(volume(&s, [1, 1, 1]), crate::fusion::tests::test_info());
        if suv {
            pet.scale = PetScale {
                unit: DisplayUnit::SuvBw,
                factor: 2.0e-4,
            };
            pet.suv = Ok(SuvFactor {
                factor: 2.0e-4,
                decay_s: 0.0,
                decayed_dose_bq: 1.0,
                reference: ScanReference::Series,
            });
            pet.default_window = (0.0, pet.scale.from_display(5.0));
        } else {
            pet.default_window = (0.0, 100.0);
        }
        pet
    }

    #[test]
    fn pet_render_defaults_and_resets() {
        let mut s = VrtState::new("ct", Modality3d::Ct);
        assert_eq!((s.pet_render, s.pet_threshold), (PetRender::Mip, None));
        s.pet_render = PetRender::Volume;
        s.pet_threshold = Some(3.0);
        s.select_preset("skin");
        assert_eq!(
            (s.pet_render, s.pet_threshold),
            (PetRender::Volume, Some(3.0))
        );
        s.reset_settings();
        assert_eq!((s.pet_render, s.pet_threshold), (PetRender::Mip, None));
        s.pet_render = PetRender::Volume;
        s.reset();
        assert_eq!(s.pet_render, PetRender::Mip);
        assert_eq!(render_key(PetRender::Mip), "mip");
        assert_eq!(render_key(PetRender::Volume), "volume");
    }

    #[test]
    fn vrt_state_surfaces_defaults() {
        let mut s = VrtState::new("ct", Modality3d::Ct);
        assert_eq!((s.surface_opacity, s.surfaces_visible), (0.4, true));
        s.surface_opacity = 0.7;
        s.surfaces_visible = false;
        // A preset keeps them, the settings reset brings them back.
        s.select_preset("skin");
        assert_eq!((s.surface_opacity, s.surfaces_visible), (0.7, false));
        s.reset_settings();
        assert_eq!((s.surface_opacity, s.surfaces_visible), (0.4, true));
        s.surface_opacity = 0.0;
        s.reset();
        assert_eq!(s.surface_opacity, DEFAULT_SURFACE_OPACITY);
    }

    #[test]
    fn f_hides_then_shows_everything() {
        // Something shown — the PET, the dose, the surfaces —: all hidden.
        assert_eq!(f_key_shows(Some(true), None, None), Some(false));
        assert_eq!(f_key_shows(None, Some(true), Some(false)), Some(false));
        assert_eq!(f_key_shows(Some(false), None, Some(true)), Some(false));
        // Nothing shown: all shown.
        assert_eq!(f_key_shows(Some(false), None, Some(false)), Some(true));
        assert_eq!(f_key_shows(None, None, Some(false)), Some(true));
        // Nothing to show: the key does nothing.
        assert_eq!(f_key_shows(None, None, None), None);
    }

    #[test]
    fn crop_note_names_what_it_cuts() {
        set_lang(Lang::Fr);
        assert_eq!(crop_note(false, false, false), None);
        assert_eq!(
            crop_note(true, false, false),
            Some("Le rognage s'applique aussi à la TEP.")
        );
        assert_eq!(
            crop_note(false, false, true),
            Some("Le rognage s'applique aussi aux surfaces.")
        );
        assert_eq!(
            crop_note(true, false, true),
            Some("Le rognage s'applique aussi à la TEP et aux surfaces.")
        );
        assert_eq!(
            crop_note(false, true, false),
            Some("Le rognage s'applique aussi à la dose.")
        );
        assert_eq!(
            crop_note(false, true, true),
            Some("Le rognage s'applique aussi à la dose et aux surfaces.")
        );
        // A PET and a dose: the PET is the one drawn (`one_functional`).
        assert_eq!(
            crop_note(true, true, false),
            Some("Le rognage s'applique aussi à la TEP.")
        );
    }

    #[test]
    fn overlay_params_follow_the_display() {
        let pet = pet_volume(true);
        let state = VrtState::new("ct", Modality3d::Ct);
        let mut d = PetDisplay::fusion("pt", "ct");
        let p = pet_overlay_params(&d, &pet, &state).unwrap();
        assert_eq!((p.lower, p.upper), pet.default_window);
        assert_eq!(p.lut, d.colormap.lut_rgba());
        assert_eq!((p.opacity, p.density), (0.5, OVERLAY_DENSITY));
        assert_eq!(p.render, PetRender::Mip);
        assert_eq!(p.threshold, pet.scale.from_display(2.5));
        d.window = Some((1.0, 9.0));
        let p = pet_overlay_params(&d, &pet, &state).unwrap();
        assert_eq!((p.lower, p.upper), (1.0, 9.0));
        // A set threshold is used, within the window.
        let mut st = state.clone();
        st.pet_threshold = Some(50.0);
        st.pet_render = PetRender::Volume;
        let p = pet_overlay_params(&d, &pet, &st).unwrap();
        assert_eq!((p.threshold, p.render), (9.0, PetRender::Volume));
        st.pet_threshold = Some(-5.0);
        assert_eq!(pet_overlay_params(&d, &pet, &st).unwrap().threshold, 1.0);
        let mut hidden = d.clone();
        hidden.visible = false;
        assert!(pet_overlay_params(&hidden, &pet, &state).is_none());
        let mut clear = d.clone();
        clear.opacity = 0.0;
        assert!(pet_overlay_params(&clear, &pet, &state).is_none());
        let alone = PetDisplay::alone("pt", Some("ct"));
        assert!(pet_overlay_params(&alone, &pet, &state).is_none());
    }

    #[test]
    fn default_threshold_is_2_5_suv_or_40_percent() {
        let suv = pet_volume(true);
        let w = suv.default_window;
        assert_eq!(default_pet_threshold(&suv, w), suv.scale.from_display(2.5));
        // Within a window that does not hold 2.5 SUV.
        let narrow = (0.0, suv.scale.from_display(2.0));
        assert_eq!(default_pet_threshold(&suv, narrow), narrow.1);
        let above = (suv.scale.from_display(3.0), suv.scale.from_display(5.0));
        assert_eq!(default_pet_threshold(&suv, above), above.0);
        let plain = pet_volume(false);
        assert_eq!(default_pet_threshold(&plain, (0.0, 100.0)), 40.0);
        assert_eq!(default_pet_threshold(&plain, (10.0, 20.0)), 14.0);
    }

    #[test]
    fn suv_unavailable_hint_says_the_default_rule() {
        set_lang(Lang::Fr);
        assert_eq!(
            suv_unavailable_hint("Bq/ml"),
            "SUV indisponible : seuil par défaut à 40 % de la fenêtre (Bq/ml)."
        );
        // The percentage is the one `default_pet_threshold` applies.
        let plain = pet_volume(false);
        assert_eq!(
            default_pet_threshold(&plain, (0.0, 100.0)),
            DEFAULT_THRESHOLD_FRACTION * 100.0
        );
        set_lang(Lang::En);
        assert_eq!(
            suv_unavailable_hint("Bq/ml"),
            "SUV unavailable: default threshold at 40 % of the window (Bq/ml)."
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn kept_pet_when_opening_the_3d() {
        let fused = PetDisplay::fusion("pt", "ct");
        assert_eq!(vrt_pet_kept(Some(&fused), "ct"), Some(fused.clone()));
        let on_plane = PetDisplay::fusion("pt", "mpr:axial:ct");
        assert_eq!(vrt_pet_kept(Some(&on_plane), "ct"), Some(on_plane.clone()));
        assert_eq!(vrt_pet_kept(Some(&fused), "other"), None);
        let alone = PetDisplay::alone("pt", Some("ct"));
        assert_eq!(vrt_pet_kept(Some(&alone), "ct"), Some(alone.rebased("ct")));
        assert_eq!(
            vrt_pet_kept(Some(&PetDisplay::alone("pt", None)), "ct"),
            None
        );
        assert_eq!(vrt_pet_kept(None, "ct"), None);
    }

    #[test]
    fn the_3d_of_a_pet_cell_is_that_of_its_ct() {
        // « TEP seule » keeps the series it was fused onto (a plane counts as its series).
        let alone = PetDisplay::alone("pt", Some("ct"));
        assert_eq!(pet_vrt_base(Some(&alone), "pt").as_deref(), Some("ct"));
        let from_plane = PetDisplay::alone("pt", Some("mpr:coronal:ct"));
        assert_eq!(pet_vrt_base(Some(&from_plane), "pt").as_deref(), Some("ct"));
        // Opened alone, another PET's display, none: the CT is searched for.
        assert_eq!(
            pet_vrt_base(Some(&PetDisplay::alone("pt", None)), "pt"),
            None
        );
        assert_eq!(pet_vrt_base(Some(&alone), "other-pt"), None);
        assert_eq!(pet_vrt_base(None, "pt"), None);

        // The kept base counts when it is a 3D base (a CT or an MR); else `choose_3d_base`.
        let modality_of = |uid: &str| {
            match uid {
                "ct" => " ct ",
                "mr" => "MR",
                "us" => "US",
                _ => "",
            }
            .to_owned()
        };
        assert_eq!(
            pet_vrt_base_3d(Some(&alone), "pt", modality_of).as_deref(),
            Some("ct")
        );
        assert_eq!(
            pet_vrt_base_3d(Some(&from_plane), "pt", modality_of).as_deref(),
            Some("ct")
        );
        let on_mr = PetDisplay::alone("pt", Some("mr"));
        assert_eq!(
            pet_vrt_base_3d(Some(&on_mr), "pt", modality_of).as_deref(),
            Some("mr")
        );
        let on_mr_plane = PetDisplay::alone("pt", Some("mpr:sagittal:mr"));
        assert_eq!(
            pet_vrt_base_3d(Some(&on_mr_plane), "pt", modality_of).as_deref(),
            Some("mr")
        );
        let on_us = PetDisplay::alone("pt", Some("us"));
        assert_eq!(pet_vrt_base_3d(Some(&on_us), "pt", modality_of), None);
        let unlisted = PetDisplay::alone("pt", Some("gone"));
        assert_eq!(pet_vrt_base_3d(Some(&unlisted), "pt", modality_of), None);
        assert_eq!(pet_vrt_base_3d(None, "pt", modality_of), None);

        // Brought into the 3D as a fusion onto the CT, with a fusion's settings.
        let mut hidden = PetDisplay::alone("pt", Some("ct"));
        hidden.visible = false;
        let fused = pet_vrt_display(Some(&hidden), "pt", "ct");
        assert_eq!(fused.mode, PetMode::Fusion);
        assert_eq!(fused.base.as_deref(), Some("ct"));
        assert_eq!(fused.colormap, PetDisplay::fusion("pt", "ct").colormap);
        assert!(!fused.visible);
        assert_eq!(vrt_pet_kept(Some(&fused), "ct"), Some(fused.clone()));
        // Without a display of that PET: a new fusion.
        let fresh = PetDisplay::fusion("pt", "ct");
        assert_eq!(pet_vrt_display(None, "pt", "ct"), fresh);
        assert_eq!(
            pet_vrt_display(Some(&PetDisplay::alone("other-pt", None)), "pt", "ct"),
            fresh
        );
        assert_eq!(
            pet_vrt_display(Some(&PetDisplay::alone("pt", None)), "pt", "ct"),
            fresh
        );
    }

    #[test]
    fn overlay_3d_reduction_of_large_overlays() {
        assert_eq!(OVERLAY_3D_BUDGET_VOXELS, 32 << 20);
        assert_eq!(
            overlay_3d_reduction_of([64, 64, 32], [4.0, 4.0, 4.0]),
            [1, 1, 1]
        );
        let dims = [440, 440, 600];
        let f = overlay_3d_reduction_of(dims, [1.65; 3]);
        assert_ne!(f, [1, 1, 1]);
        let voxels: u64 = (0..3)
            .map(|a| (dims[a] as u64).div_ceil(u64::from(f[a])))
            .product();
        assert!(voxels <= OVERLAY_3D_BUDGET_VOXELS, "{f:?} keeps {voxels}");
        let small = volume(&series(4, 4.0, &heights(3, 4.0), json!({})), [1, 1, 1]);
        assert_eq!(overlay_3d_reduction(&small), [1, 1, 1]);
    }

    /// A dose volume of 4 × 4 × 3 voxels of 3 mm in Gy, whose largest dose
    /// is `maximum`.
    fn dose_volume(maximum: f64) -> DoseVolume {
        let s = series(
            4,
            3.0,
            &heights(3, 3.0),
            json!({"30040002": {"vr": "CS", "Value": ["GY"]}}),
        );
        DoseVolume {
            volume: volume(&s, [1, 1, 1]),
            info: DoseInfo::from_instance(s.meta(0)),
            maximum,
            minimum: 0.0,
        }
    }

    /// A reference dose of `gy` typed by the user.
    fn reference(gy: f64) -> ReferenceDose {
        ReferenceDose {
            gy,
            source: ReferenceSource::User,
        }
    }

    /// A dose fused onto `ct`, drawn as isodose lines (isosurfaces in 3D).
    fn dose_lines() -> DoseDisplay {
        DoseDisplay {
            style: DoseStyle::Lines,
            ..DoseDisplay::fusion("dose", "plan", "ct")
        }
    }

    #[test]
    fn dose_lines_give_isosurfaces() {
        let dose = dose_volume(64.94);
        let state = VrtState::new("ct", Modality3d::Ct);
        let d = dose_lines();
        let p = dose_overlay_params(&d, &dose, &reference(60.0), &state).unwrap();
        assert_eq!(p.render, OverlayRender::Isosurfaces);
        let gy: Vec<f64> = p.levels.iter().map(|l| l.value).collect();
        let expected = [64.2, 60.0, 57.0, 54.0, 48.0, 42.0, 30.0, 18.0];
        assert_eq!(gy.len(), expected.len(), "{gy:?}");
        for (got, want) in gy.iter().zip(expected) {
            assert!((got - want).abs() < 1e-9, "{gy:?}");
        }
        let rgb: Vec<[u8; 3]> = p.levels.iter().map(|l| l.rgb).collect();
        let colours: Vec<[u8; 3]> = PRESET_STANDARD
            .iter()
            .map(|&p| oxideviewer_core::isodose::isodose_color(p))
            .collect();
        assert_eq!(rgb, colours);
        // The dose's opacity, a shell at half of it; the wash's table and
        // window for the rest (unused by the shells).
        assert_eq!(
            (p.opacity, p.density),
            (DEFAULT_DOSE_OPACITY, OVERLAY_DENSITY)
        );
        assert_eq!(p.shell_alpha(), 0.25);
        assert_eq!(p.lut, Colormap::Rainbow.lut_rgba());
        assert!((p.lower - 6.0).abs() < 1e-9 && (p.upper - 66.0).abs() < 1e-9);
        assert_eq!(p.threshold, p.lower);
        assert_eq!(isosurfaces_dropped(&d, 60.0), 0);

        // Ten visible levels: the eight highest drawn, two said dropped.
        let mut ten = d.clone();
        assert!(add_level(&mut ten.levels, 20.0));
        assert!(add_level(&mut ten.levels, 10.0));
        let p10 = dose_overlay_params(&ten, &dose, &reference(60.0), &state).unwrap();
        assert_eq!(p10.levels, p.levels);
        assert_eq!(p10.levels.len(), MAX_ISOSURFACES);
        assert_eq!(isosurfaces_dropped(&ten, 60.0), 2);
        // A hidden level is neither drawn nor dropped: 30 % takes 107 %'s place.
        ten.levels[0].visible = false;
        let p9 = dose_overlay_params(&ten, &dose, &reference(60.0), &state).unwrap();
        assert!((p9.levels[0].value - 60.0).abs() < 1e-9);
        assert!((p9.levels[7].value - 12.0).abs() < 1e-9);
        assert_eq!(isosurfaces_dropped(&ten, 60.0), 1);
        // A duplicate level counts once.
        let mut twice = d.clone();
        twice.levels.push(twice.levels[2]);
        assert_eq!(
            dose_overlay_params(&twice, &dose, &reference(60.0), &state)
                .unwrap()
                .levels,
            p.levels
        );
        assert_eq!(isosurfaces_dropped(&twice, 60.0), 0);
        // All levels hidden: an empty scene of shells, still a dose.
        let mut none = d.clone();
        none.levels.iter_mut().for_each(|l| l.visible = false);
        let empty = dose_overlay_params(&none, &dose, &reference(60.0), &state).unwrap();
        assert!(empty.levels.is_empty());
        assert!(empty.shell_levels().is_empty());
    }

    #[test]
    fn isosurface_levels_are_the_shells_drawn() {
        let dose = dose_volume(64.94);
        let state = VrtState::new("ct", Modality3d::Ct);
        let mut d = dose_lines();
        // The levels of the shells, (percent, Gy): those `dose_overlay_params` draws.
        let shells = |d: &DoseDisplay| -> Vec<f64> {
            dose_overlay_params(d, &dose, &reference(60.0), &state)
                .unwrap()
                .levels
                .iter()
                .map(|l| l.value)
                .collect()
        };
        let levels = isosurface_levels(&d, 60.0);
        let percents: Vec<f64> = levels.iter().map(|&(p, _)| p).collect();
        assert_eq!(percents, PRESET_STANDARD.to_vec());
        let gy: Vec<f64> = levels.iter().map(|&(_, gy)| gy).collect();
        assert_eq!(gy, shells(&d));
        // Ten visible: the eight highest.
        assert!(add_level(&mut d.levels, 20.0));
        assert!(add_level(&mut d.levels, 10.0));
        let levels = isosurface_levels(&d, 60.0);
        assert_eq!(levels.len(), MAX_ISOSURFACES);
        assert_eq!(levels[0].0, 107.0);
        assert_eq!(levels[7].0, 30.0);
        let gy: Vec<f64> = levels.iter().map(|&(_, gy)| gy).collect();
        assert_eq!(gy, shells(&d));
        // None visible: none.
        d.levels.iter_mut().for_each(|l| l.visible = false);
        assert!(isosurface_levels(&d, 60.0).is_empty());
    }

    #[test]
    fn a_dose_error_has_shells_on_both_sides_and_a_mip_of_its_overdoses() {
        let dose = dose_volume(2.0);
        let state = VrtState::new("ct", Modality3d::Ct);
        let mut d = dose_lines();
        crate::dose::fit_to_type(&mut d, true);
        let params = dose_overlay_params(&d, &dose, &reference(2.0), &state).unwrap();
        let values: Vec<f64> = params.levels.iter().map(|l| l.value).collect();
        assert_eq!(values, vec![1.5, 1.0, 0.5, -0.5, -1.0, -1.5]);
        assert_eq!(
            params.levels[5].rgb,
            oxideviewer_core::isodose::error_color(-75.0)
        );
        assert_eq!(isosurfaces_dropped(&d, 2.0), 0);
        // Five magnitudes: both sides of the four largest, one said dropped
        // twice (its two lines).
        assert!(add_level(&mut d.levels, 10.0));
        assert!(add_level(&mut d.levels, 5.0));
        let shown = isosurface_levels(&d, 2.0);
        assert_eq!(shown.len(), MAX_ISOSURFACES);
        assert_eq!((shown[0].0, shown[3].0, shown[4].0), (75.0, 10.0, -10.0));
        assert_eq!(isosurfaces_dropped(&d, 2.0), 2);
        // The wash: a MIP of the signed window, its overdoses beyond the band.
        d.style = DoseStyle::Wash;
        let mip = dose_overlay_params(&d, &dose, &reference(2.0), &state).unwrap();
        assert_eq!((mip.lower, mip.upper), (-2.0, 2.0));
        assert!((mip.threshold - 0.2).abs() < 1e-12);
    }

    #[test]
    fn dropped_levels_say_how_many() {
        set_lang(Lang::Fr);
        assert_eq!(levels_dropped_text(0), None);
        assert_eq!(
            levels_dropped_text(1).as_deref(),
            Some("1 niveau non montré en 3D (8 au plus)")
        );
        assert_eq!(
            levels_dropped_text(2).as_deref(),
            Some("2 niveaux non montrés en 3D (8 au plus)")
        );
        set_lang(Lang::En);
        assert_eq!(
            levels_dropped_text(2).as_deref(),
            Some("2 levels not shown in 3D (8 at most)")
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn dose_render_follows_the_style() {
        assert_eq!(dose_render_key(DoseStyle::Lines), "isosurfaces");
        assert_eq!(dose_render_key(DoseStyle::Wash), "mip");
    }

    #[test]
    fn reset_dose_in_3d() {
        let mut d = DoseDisplay {
            opacity: 0.8,
            window_pct: Some((50.0, 100.0)),
            colormap: Colormap::HotIron,
            unit: DoseUnitChoice::Percent,
            reference: Some(50.0),
            visible: false,
            ..DoseDisplay::fusion("dose", "plan", "ct")
        };
        d.levels[0].visible = false;
        let kept = d.clone();
        reset_dose_3d(&mut d);
        // Window, opacity and isosurfaces back; the rest as it was (as `R` keeps a PET's table).
        assert_eq!(
            d,
            DoseDisplay {
                window_pct: None,
                opacity: DEFAULT_DOSE_OPACITY,
                style: DoseStyle::Lines,
                ..kept
            }
        );
    }

    #[test]
    fn dose_loading_says_images_then_upload() {
        set_lang(Lang::Fr);
        let loading = OverlayVolumeState::Loading {
            loaded: 10,
            total: 40,
        };
        assert_eq!(
            dose_loading(Some(&loading), None),
            Some((0.25, "Dose : chargement 10 / 40 images".to_owned()))
        );
        let ready = OverlayVolumeState::Ready(std::sync::Arc::new(dose_volume(66.0)));
        assert_eq!(dose_loading(Some(&ready), None), None);
        assert_eq!(
            dose_loading(Some(&ready), Some((3, 4))),
            Some((0.75, "Préparation de la dose… 75 %".to_owned()))
        );
        let failed = OverlayVolumeState::Failed("x".into());
        assert_eq!(dose_loading(Some(&failed), None), None);
        assert_eq!(dose_loading(None, None), None);
    }

    #[test]
    fn reduced_doses_say_so() {
        set_lang(Lang::Fr);
        let dose = dose_volume(66.0);
        assert_eq!(dose_reduced_text(&dose.volume, [1, 1, 1]), None);
        assert_eq!(
            dose_reduced_text(&dose.volume, [2, 2, 3]).as_deref(),
            Some("Dose réduite : 2 × 2 × 1, voxels de 6 × 6 × 9 mm ; maximum moyenné")
        );
        assert_eq!(dose_reduced_text(&dose.volume, [0, 1, 1]), None);
    }

    #[test]
    fn dose_wash_gives_a_mip() {
        let dose = dose_volume(64.94);
        let state = VrtState::new("ct", Modality3d::Ct);
        let mut d = DoseDisplay::fusion("dose", "plan", "ct");
        assert_eq!(d.style, DoseStyle::Wash);
        d.opacity = 0.7;
        let p = dose_overlay_params(&d, &dose, &reference(60.0), &state).unwrap();
        assert_eq!(p.render, OverlayRender::Mip);
        // 10–110 % of 60 Gy, the 2D wash's window; its lower bound the threshold.
        let (lower, upper) = wash_window_gy(&d, 60.0);
        assert!((lower - 6.0).abs() < 1e-9 && (upper - 66.0).abs() < 1e-9);
        assert_eq!((p.lower, p.upper, p.threshold), (lower, upper, lower));
        assert_eq!(p.lut, Colormap::Rainbow.lut_rgba());
        assert_eq!((p.opacity, p.density), (0.7, OVERLAY_DENSITY));
        assert!(p.levels.is_empty());
        // The display's window and table.
        d.window_pct = Some((50.0, 100.0));
        d.colormap = Colormap::HotIron;
        let p = dose_overlay_params(&d, &dose, &reference(60.0), &state).unwrap();
        assert_eq!((p.lower, p.upper, p.threshold), (30.0, 60.0, 30.0));
        assert_eq!(p.lut, Colormap::HotIron.lut_rgba());
        // The state's PET render does not change the dose's.
        let mut volume_render = state.clone();
        volume_render.pet_render = PetRender::Volume;
        assert_eq!(
            dose_overlay_params(&d, &dose, &reference(60.0), &volume_render),
            Some(p)
        );
    }

    #[test]
    fn hidden_or_unknown_dose_draws_nothing() {
        let dose = dose_volume(64.94);
        let state = VrtState::new("ct", Modality3d::Ct);
        let r = reference(60.0);
        for style in [DoseStyle::Lines, DoseStyle::Wash] {
            let d = DoseDisplay {
                style,
                ..DoseDisplay::fusion("dose", "plan", "ct")
            };
            assert!(dose_overlay_params(&d, &dose, &r, &state).is_some());
            let hidden = DoseDisplay {
                visible: false,
                ..d.clone()
            };
            assert_eq!(dose_overlay_params(&hidden, &dose, &r, &state), None);
            for opacity in [0.0, -0.5, f64::NAN] {
                let clear = DoseDisplay {
                    opacity,
                    ..d.clone()
                };
                assert_eq!(dose_overlay_params(&clear, &dose, &r, &state), None);
            }
            let alone = DoseDisplay {
                style,
                ..DoseDisplay::alone("dose", "plan")
            };
            assert_eq!(dose_overlay_params(&alone, &dose, &r, &state), None);
            // No usable reference: the levels and the window are unknown.
            for gy in [0.0, -60.0, f64::NAN, f64::INFINITY] {
                assert_eq!(
                    dose_overlay_params(&d, &dose, &reference(gy), &state),
                    None,
                    "{gy}"
                );
            }
        }
    }

    #[test]
    fn kept_dose_enters_3d_as_isosurfaces() {
        let fused = DoseDisplay {
            opacity: 0.7,
            window_pct: Some((50.0, 110.0)),
            ..DoseDisplay::fusion("dose", "plan", "ct")
        };
        let lines = DoseDisplay {
            style: DoseStyle::Lines,
            ..fused.clone()
        };
        assert_eq!(vrt_dose_kept(Some(&fused), "ct"), Some(lines.clone()));
        // Already lines: kept as it is.
        assert_eq!(vrt_dose_kept(Some(&lines), "ct"), Some(lines.clone()));
        // Fused onto an MPR plane of the CT.
        let on_plane = DoseDisplay {
            base: Some("mpr:axial:ct".into()),
            ..fused.clone()
        };
        assert_eq!(
            vrt_dose_kept(Some(&on_plane), "ct"),
            Some(DoseDisplay {
                style: DoseStyle::Lines,
                ..on_plane.clone()
            })
        );
        // A dose alone after a fusion onto the CT: fused again, as lines.
        let alone = DoseDisplay {
            base: Some("ct".into()),
            ..DoseDisplay::alone("dose", "plan")
        };
        let rebased = DoseDisplay {
            style: DoseStyle::Lines,
            ..alone.rebased("ct")
        };
        assert_eq!(rebased.mode, DoseMode::Fusion);
        assert_eq!(vrt_dose_kept(Some(&alone), "ct"), Some(rebased));
        // Any other dose is dropped.
        assert_eq!(vrt_dose_kept(Some(&fused), "other"), None);
        assert_eq!(
            vrt_dose_kept(Some(&DoseDisplay::alone("dose", "plan")), "ct"),
            None
        );
        assert_eq!(vrt_dose_kept(None, "ct"), None);
    }

    #[test]
    fn pet_wins_over_dose_in_3d() {
        set_lang(Lang::Fr);
        let pet = PetDisplay::fusion("pt", "ct");
        let dose = DoseDisplay::fusion("dose", "plan", "ct");
        let (p, d, note) = one_functional(Some(pet.clone()), Some(dose.clone()));
        assert_eq!((p, d), (Some(pet.clone()), None));
        assert_eq!(note, Some(OverlayNote::DoseRemoved));
        assert_eq!(
            note.map(OverlayNote::text),
            Some(
                "Une seule carte en 3D : la dose est retirée (onglet « Dose » pour la montrer à la place de la TEP)."
            )
        );
        assert_eq!(
            one_functional(Some(pet.clone()), None),
            (Some(pet.clone()), None, None)
        );
        assert_eq!(
            one_functional(None, Some(dose.clone())),
            (None, Some(dose.clone()), None)
        );
        assert_eq!(one_functional(None, None), (None, None, None));
        set_lang(Lang::En);
        let (_, _, note) = one_functional(Some(pet.clone()), Some(dose.clone()));
        assert_eq!(
            note.map(OverlayNote::text),
            Some(
                "One map in 3D: the dose is removed (the “Dose” tab shows it instead of the PET)."
            )
        );
        set_lang(Lang::De);
        let (_, _, note) = one_functional(Some(pet), Some(dose));
        let note = note.map(OverlayNote::text);
        assert!(note.is_some_and(|n| n.contains("Dosis")), "{note:?}");
        set_lang(Lang::Fr);
    }

    #[test]
    fn overlay_notes_say_what_was_removed() {
        set_lang(Lang::Fr);
        assert_eq!(
            OverlayNote::PetRemoved.text(),
            "Une seule carte en 3D : la TEP est retirée (onglet « TEP » pour la montrer à la place de la dose)."
        );
        set_lang(Lang::En);
        assert_eq!(
            OverlayNote::PetRemoved.text(),
            "One map in 3D: the PET is removed (the “PET” tab shows it instead of the dose)."
        );
        set_lang(Lang::De);
        assert!(OverlayNote::PetRemoved.text().contains("PET wird entfernt"));
        assert!(
            OverlayNote::DoseRemoved
                .text()
                .contains("Dosis wird entfernt")
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn opening_the_3d_keeps_one_functional() {
        set_lang(Lang::Fr);
        let pet = PetDisplay::fusion("pt", "ct");
        let dose = DoseDisplay::fusion("dose", "plan", "ct");
        let lines = DoseDisplay {
            style: DoseStyle::Lines,
            ..dose.clone()
        };
        let own = |pet: Option<&PetDisplay>, dose: Option<&DoseDisplay>| Carried {
            pet: pet.cloned(),
            dose: dose.cloned(),
        };
        // The cell's own dose on the CT: kept, as isosurfaces, without a note.
        assert_eq!(
            vrt_overlays_kept(Carried::default(), own(None, Some(&dose)), "ct"),
            (None, Some(lines.clone()), None)
        );
        // Its PET and its dose: the PET wins, the dose removed and said.
        assert_eq!(
            vrt_overlays_kept(Carried::default(), own(Some(&pet), Some(&dose)), "ct"),
            (Some(pet.clone()), None, Some(OverlayNote::DoseRemoved))
        );
        // Carried by the opening (a dose shown alone, rebased onto the CT): it, not the cell's.
        let carried = Carried {
            pet: None,
            dose: Some(DoseDisplay::alone("dose", "plan").rebased("ct")),
        };
        let (p, d, note) = vrt_overlays_kept(carried, own(None, None), "ct");
        assert_eq!((p, note), (None, None));
        let d = d.expect("the carried dose is kept");
        assert_eq!((d.mode, d.style), (DoseMode::Fusion, DoseStyle::Lines));
        assert_eq!(d.base.as_deref(), Some("ct"));
        // A dose of the MPR planes of the CT (« MPR + 3D »), carried: kept.
        let on_plane = DoseDisplay::fusion("dose", "plan", "mpr:axial:ct");
        let carried = Carried {
            pet: None,
            dose: Some(on_plane.clone()),
        };
        assert_eq!(
            vrt_overlays_kept(carried, own(None, None), "ct").1,
            Some(DoseDisplay {
                style: DoseStyle::Lines,
                ..on_plane
            })
        );
        // A carried PET and the cell's own dose: the PET wins.
        let carried = Carried {
            pet: Some(pet.clone()),
            dose: None,
        };
        assert_eq!(
            vrt_overlays_kept(carried, own(None, Some(&dose)), "ct"),
            (Some(pet.clone()), None, Some(OverlayNote::DoseRemoved))
        );
        // Overlays of another series: dropped.
        let other = DoseDisplay::fusion("dose", "plan", "mr");
        assert_eq!(
            vrt_overlays_kept(Carried::default(), own(None, Some(&other)), "ct"),
            (None, None, None)
        );
    }

    #[test]
    fn brought_overlays_replace_the_cells() {
        let pet = PetDisplay::fusion("pt", "ct");
        let dose = DoseDisplay::fusion("dose", "plan", "ct");
        let lines = DoseDisplay {
            style: DoseStyle::Lines,
            ..dose.clone()
        };
        let with = |pet: Option<&PetDisplay>, dose: Option<&DoseDisplay>| Carried {
            pet: pet.cloned(),
            dose: dose.cloned(),
        };
        // Nothing carried, or nothing kept on the CT: the cell unchanged.
        assert_eq!(
            vrt_overlays_brought(Carried::default(), with(Some(&pet), None), "ct"),
            None
        );
        let elsewhere = DoseDisplay::fusion("dose", "plan", "mr");
        assert_eq!(
            vrt_overlays_brought(with(None, Some(&elsewhere)), with(Some(&pet), None), "ct"),
            None
        );
        // A dose brought onto a 3D cell with a PET: the PET removed, said.
        assert_eq!(
            vrt_overlays_brought(with(None, Some(&dose)), with(Some(&pet), None), "ct"),
            Some((None, Some(lines.clone()), Some(OverlayNote::PetRemoved)))
        );
        // A PET brought onto a 3D cell with a dose: the dose removed, said.
        assert_eq!(
            vrt_overlays_brought(with(Some(&pet), None), with(None, Some(&lines)), "ct"),
            Some((Some(pet.clone()), None, Some(OverlayNote::DoseRemoved)))
        );
        // Both brought: the PET wins.
        assert_eq!(
            vrt_overlays_brought(with(Some(&pet), Some(&dose)), Carried::default(), "ct"),
            Some((Some(pet.clone()), None, Some(OverlayNote::DoseRemoved)))
        );
        // Its own PET brought again: kept, nothing removed.
        assert_eq!(
            vrt_overlays_brought(with(Some(&pet), None), with(Some(&pet), None), "ct"),
            Some((Some(pet.clone()), None, None))
        );
        // A dose brought onto a cell with none: as isosurfaces, nothing said.
        assert_eq!(
            vrt_overlays_brought(with(None, Some(&dose)), Carried::default(), "ct"),
            Some((None, Some(lines), None))
        );
    }

    #[test]
    fn dose_cell_brings_its_dose_to_the_3d() {
        // A dose shown alone: overlaid on the CT, its instance and settings kept.
        let alone = DoseDisplay {
            instance: "beam".into(),
            opacity: 0.7,
            ..DoseDisplay::alone("dose", "plan")
        };
        let brought = dose_vrt_display(Some(&alone), "dose", "ct", Some("plan"))
            .expect("the dose alone is brought");
        assert_eq!(brought, alone.rebased("ct"));
        assert_eq!(
            (brought.mode, brought.instance.as_str()),
            (DoseMode::Fusion, "beam")
        );
        assert_eq!(brought.opacity, 0.7);
        // An MPR plane of the dose was overlaid on: its source is the base.
        assert_eq!(
            dose_vrt_display(Some(&alone), "dose", "mpr:axial:ct", None).and_then(|d| d.base),
            Some("ct".to_owned())
        );
        // No display of that dose: a new overlay of the chosen instance.
        let other = DoseDisplay::alone("other", "x");
        assert_eq!(
            dose_vrt_display(Some(&other), "dose", "ct", Some("plan")),
            Some(DoseDisplay::fusion("dose", "plan", "ct"))
        );
        assert_eq!(
            dose_vrt_display(None, "dose", "ct", Some("plan")),
            Some(DoseDisplay::fusion("dose", "plan", "ct"))
        );
        // Nor an instance: nothing.
        assert_eq!(dose_vrt_display(None, "dose", "ct", None), None);
    }

    #[test]
    fn dose_3d_kept_base() {
        let modality_of = |uid: &str| {
            match uid {
                "ct" => " ct ",
                "mr" => "MR",
                _ => "",
            }
            .to_owned()
        };
        let fused = DoseDisplay::fusion("dose", "plan", "ct");
        assert_eq!(
            dose_vrt_base_3d(Some(&fused), "dose", modality_of).as_deref(),
            Some("ct")
        );
        let on_plane = DoseDisplay::fusion("dose", "plan", "mpr:coronal:ct");
        assert_eq!(
            dose_vrt_base_3d(Some(&on_plane), "dose", modality_of).as_deref(),
            Some("ct")
        );
        let alone_after_ct = DoseDisplay {
            base: Some("ct".into()),
            ..DoseDisplay::alone("dose", "plan")
        };
        assert_eq!(
            dose_vrt_base_3d(Some(&alone_after_ct), "dose", modality_of).as_deref(),
            Some("ct")
        );
        // A series the study does not list.
        let unlisted = DoseDisplay::fusion("dose", "plan", "gone");
        assert_eq!(dose_vrt_base_3d(Some(&unlisted), "dose", modality_of), None);
        // Without a base, another dose's display, none: the CT is searched for.
        let alone = DoseDisplay::alone("dose", "plan");
        assert_eq!(dose_vrt_base_3d(Some(&alone), "dose", modality_of), None);
        assert_eq!(dose_vrt_base_3d(Some(&fused), "other", modality_of), None);
        assert_eq!(dose_vrt_base_3d(None, "dose", modality_of), None);
    }

    /// A series `uid` of `modality` in frame of reference `frame`: 16 × 16
    /// images of 1 mm at the heights `z`.
    fn framed(uid: &str, modality: &str, frame: &str, z: &[f64]) -> ImageStack {
        series(
            16,
            1.0,
            z,
            json!({
                "0020000E": {"vr": "UI", "Value": [uid]},
                "00080060": {"vr": "CS", "Value": [modality]},
                "00200052": {"vr": "UI", "Value": [frame]}
            }),
        )
    }

    fn base<'a>(uid: &'a str, modality: &'a str, stack: &'a ImageStack) -> BaseCandidate<'a> {
        BaseCandidate {
            series_uid: uid,
            modality,
            series_number: None,
            stack,
        }
    }

    fn summary(uid: &str, modality: &str, number: i32) -> SeriesSummary {
        SeriesSummary {
            series_uid: uid.into(),
            modality: modality.into(),
            series_number: Some(number),
            ..SeriesSummary::default()
        }
    }

    #[test]
    fn only_ct_and_mr_are_3d_bases() {
        assert!(is_3d_base_modality("CT"));
        assert!(is_3d_base_modality(" mr "));
        for other in ["PT", "NM", "US", "RTDOSE", "SEG", "SM", ""] {
            assert!(!is_3d_base_modality(other), "{other}");
        }
    }

    #[test]
    fn pet_3d_base_prefers_the_ct() {
        // A PET-CT and an MR of one frame of reference: the CT, even listed
        // after the MR, with fewer images and a larger series number.
        let pet = framed("pt", "PT", "F", &heights(16, 4.0));
        let mr = framed("mr", "MR", "F", &heights(64, 1.0));
        let ct = framed("ct", "CT", "F", &heights(32, 2.0));
        let candidates = [
            BaseCandidate {
                series_number: Some(1),
                ..base("mr", "MR", &mr)
            },
            BaseCandidate {
                series_number: Some(9),
                ..base("ct", "CT", &ct)
            },
        ];
        assert_eq!(choose_3d_base(&pet, &candidates, &[]).as_deref(), Ok("ct"));
        // The kept CT counts as it is.
        let modality_of = |uid: &str| if uid == "ct" { "CT" } else { "MR" }.to_owned();
        let alone = PetDisplay::alone("pt", Some("ct"));
        assert_eq!(
            pet_vrt_base_3d(Some(&alone), "pt", modality_of).as_deref(),
            Some("ct")
        );
    }

    #[test]
    fn pet_3d_base_falls_back_to_the_mr() {
        // No CT of the frame (one of another frame, an US of it): the MR.
        let pet = framed("pt", "PT", "F", &heights(16, 4.0));
        let mr = framed("mr", "MR", "F", &heights(64, 1.0));
        let ct = framed("ct", "CT", "G", &heights(32, 2.0));
        let us = framed("us", "US", "F", &heights(64, 1.0));
        let candidates = [
            base("ct", "CT", &ct),
            base("us", "US", &us),
            base("mr", "MR", &mr),
        ];
        assert_eq!(choose_3d_base(&pet, &candidates, &[]).as_deref(), Ok("mr"));
        // « TEP seule » after a fusion onto the MR: the MR, without a search.
        let modality_of = |uid: &str| if uid == "mr" { "MR" } else { "" }.to_owned();
        let alone = PetDisplay::alone("pt", Some("mpr:axial:mr"));
        assert_eq!(
            pet_vrt_base_3d(Some(&alone), "pt", modality_of).as_deref(),
            Some("mr")
        );
        // Brought into the 3D of the MR as a fusion onto it.
        let fused = pet_vrt_display(Some(&alone), "pt", "mr");
        assert_eq!(fused.mode, PetMode::Fusion);
        assert_eq!(fused.base.as_deref(), Some("mr"));
    }

    #[test]
    fn dose_3d_base_on_an_mr() {
        let modality_of = |uid: &str| if uid == "mr" { " mr " } else { "" }.to_owned();
        // Overlaid on the MR (or one of its planes): the 3D of the MR.
        let fused = DoseDisplay::fusion("dose", "plan", "mr");
        assert_eq!(
            dose_vrt_base_3d(Some(&fused), "dose", modality_of).as_deref(),
            Some("mr")
        );
        let on_plane = DoseDisplay::fusion("dose", "plan", "mpr:sagittal:mr");
        assert_eq!(
            dose_vrt_base_3d(Some(&on_plane), "dose", modality_of).as_deref(),
            Some("mr")
        );
        // Shown alone: the MR of its frame, brought in as lines.
        let dose = framed("dose", "RTDOSE", "F", &heights(20, 3.0));
        let mr = framed("mr", "MR", "F", &heights(64, 1.0));
        let other = framed("ot", "OT", "F", &heights(64, 1.0));
        assert_eq!(
            choose_3d_base(
                &dose,
                &[base("ot", "OT", &other), base("mr", "MR", &mr)],
                &[]
            )
            .as_deref(),
            Ok("mr")
        );
        let shown = dose_vrt_display(None, "dose", "mr", Some("plan")).unwrap();
        assert_eq!(shown.base.as_deref(), Some("mr"));
    }

    #[test]
    fn no_3d_base_of_another_frame() {
        let pet = framed("pt", "PT", "F", &heights(16, 4.0));
        let ct = framed("ct", "CT", "G", &heights(32, 2.0));
        let mr = framed("mr", "MR", "G", &heights(64, 1.0));
        // Of the PET's frame, but not a 3D base.
        let us = framed("us", "US", "F", &heights(64, 1.0));
        let nm = framed("nm", "NM", "F", &heights(64, 1.0));
        let candidates = [
            base("ct", "CT", &ct),
            base("mr", "MR", &mr),
            base("us", "US", &us),
            base("nm", "NM", &nm),
        ];
        assert_eq!(
            choose_3d_base(&pet, &candidates, &[]),
            Err(NoBase::NoCandidate)
        );
        assert_eq!(choose_3d_base(&pet, &[], &[]), Err(NoBase::NoCandidate));
    }

    #[test]
    fn vrt_bases_are_ct_then_mr() {
        let list = [
            summary("mr-1", "MR", 1),
            summary("pt", "PT", 2),
            summary("ct-7", "CT", 7),
            summary("us", "US", 3),
            summary("ct-4", " ct ", 4),
            summary("mr-0", "MR", 0),
        ];
        let uids: Vec<String> = vrt_base_series(&list)
            .into_iter()
            .map(|s| s.series_uid)
            .collect();
        assert_eq!(uids, ["ct-4", "ct-7", "mr-0", "mr-1"]);
    }

    #[test]
    fn vrt_frames_include_mr_series() {
        let list = [
            summary("ct", "CT", 2),
            summary("mr", "MR", 17),
            summary("pt", "PT", 6),
        ];
        // Until the MR's metadata is read, nothing is said.
        let read = vec![("ct".to_owned(), Some("F".to_owned()))];
        assert_eq!(vrt_frames(&list, &read), None);
        // The MR's frame counts as the CT's; the PET's never.
        let read = vec![
            ("pt".to_owned(), Some("P".to_owned())),
            ("mr".to_owned(), Some("M".to_owned())),
            ("ct".to_owned(), Some("F".to_owned())),
        ];
        assert_eq!(
            vrt_frames(&list, &read),
            Some(vec!["F".to_owned(), "M".to_owned()])
        );
        // An MR alone (no CT), a series without a frame, the same frame twice.
        let list = [summary("mr", "MR", 17), summary("mr2", "MR", 18)];
        let read = vec![
            ("mr".to_owned(), Some("M".to_owned())),
            ("mr2".to_owned(), None),
        ];
        assert_eq!(vrt_frames(&list, &read), Some(vec!["M".to_owned()]));
        let read = vec![
            ("mr".to_owned(), Some("M".to_owned())),
            ("mr2".to_owned(), Some("M".to_owned())),
        ];
        assert_eq!(vrt_frames(&list, &read), Some(vec!["M".to_owned()]));
        assert_eq!(vrt_frames(&[], &[]), Some(Vec::new()));
    }

    #[test]
    fn functional_params_of_both() {
        let pet = std::sync::Arc::new(pet_volume(true));
        let dose = std::sync::Arc::new(dose_volume(66.0));
        let state = VrtState::new("ct", Modality3d::Ct);
        let pet_display = PetDisplay::fusion("pt", "ct");
        let f_pet = Functional3d::Pet {
            display: pet_display.clone(),
            volume: pet.clone(),
        };
        assert_eq!(
            f_pet.params(&state),
            pet_overlay_params(&pet_display, &pet, &state)
        );
        assert!(f_pet.params(&state).is_some());
        assert_eq!(f_pet.key(), "pet");
        assert_eq!(f_pet.unit(), "SUVbw");
        assert_eq!(f_pet.texture_scale(), pet.texture_scale());
        assert!(std::ptr::eq(f_pet.volume(), &pet.volume));
        assert_eq!(f_pet.reduction(), [1, 1, 1]);

        let r = reference(60.0);
        let mut dose_display = dose_lines();
        let f_dose = Functional3d::Dose {
            display: dose_display.clone(),
            volume: dose.clone(),
            reference: r.clone(),
        };
        assert_eq!(
            f_dose.params(&state),
            dose_overlay_params(&dose_display, &dose, &r, &state)
        );
        assert_eq!(
            f_dose.params(&state).map(|p| p.render),
            Some(OverlayRender::Isosurfaces)
        );
        assert_eq!(f_dose.key(), "dose");
        assert_eq!(f_dose.unit(), "Gy");
        assert_eq!(f_dose.texture_scale(), 66.0);
        assert!(std::ptr::eq(f_dose.volume(), &dose.volume));
        assert_eq!(f_dose.reduction(), overlay_3d_reduction(&dose.volume));
        // The unit of the 2D scales.
        dose_display.unit = DoseUnitChoice::Percent;
        let percent = Functional3d::Dose {
            display: dose_display,
            volume: dose.clone(),
            reference: r.clone(),
        };
        assert_eq!(percent.unit(), "%");
        // Hidden: nothing drawn.
        let hidden = Functional3d::Dose {
            display: DoseDisplay {
                visible: false,
                ..dose_lines()
            },
            volume: dose.clone(),
            reference: r,
        };
        assert_eq!(hidden.params(&state), None);
    }

    #[test]
    fn functional_3d_is_a_memo_value() {
        fn memo_value<T: Clone + PartialEq + Send + Sync + 'static>() {}
        memo_value::<Functional3d>();
        let dose = std::sync::Arc::new(dose_volume(66.0));
        let a = Functional3d::Dose {
            display: dose_lines(),
            volume: dose.clone(),
            reference: reference(60.0),
        };
        assert_eq!(a, a.clone());
        // Volumes compare by identity: the same values built again differ.
        let again = Functional3d::Dose {
            display: dose_lines(),
            volume: std::sync::Arc::new(dose_volume(66.0)),
            reference: reference(60.0),
        };
        assert_ne!(a, again);
        let other_reference = Functional3d::Dose {
            display: dose_lines(),
            volume: dose,
            reference: reference(50.0),
        };
        assert_ne!(a, other_reference);
        let pet = std::sync::Arc::new(pet_volume(true));
        let p = Functional3d::Pet {
            display: PetDisplay::fusion("pt", "ct"),
            volume: pet,
        };
        assert_eq!(p, p.clone());
        assert_ne!(p, a);
    }

    #[test]
    fn pet_threshold_is_the_one_drawn() {
        let pet = pet_volume(true);
        let mut state = VrtState::new("ct", Modality3d::Ct);
        let d = PetDisplay::fusion("pt", "ct");
        assert_eq!(pet_threshold(&d, &pet, &state), pet.scale.from_display(2.5));
        state.pet_threshold = Some(1e9);
        assert_eq!(pet_threshold(&d, &pet, &state), pet.default_window.1);
        // Hidden: no overlay drawn, the threshold still said.
        let mut hidden = d.clone();
        hidden.visible = false;
        state.pet_threshold = None;
        assert!(pet_overlay_params(&hidden, &pet, &state).is_none());
        assert_eq!(
            pet_threshold(&hidden, &pet, &state),
            pet_overlay_params(&d, &pet, &state).unwrap().threshold
        );
    }

    #[test]
    fn reduced_pets_say_so() {
        set_lang(Lang::Fr);
        // 4 × 4 × 3 voxels of 4 mm.
        let v = volume(&series(4, 4.0, &heights(3, 4.0), json!({})), [1, 1, 1]);
        assert_eq!(pet_reduced_text(&v, [1, 1, 1]), None);
        assert_eq!(
            pet_reduced_text(&v, [2, 2, 3]).as_deref(),
            Some("TEP réduite : 2 × 2 × 1, voxels de 8 × 8 × 12 mm ; SUV max moyenné")
        );
        assert_eq!(pet_reduced_text(&v, [0, 1, 1]), None);
    }

    #[test]
    fn pet_loading_says_images_then_upload() {
        set_lang(Lang::Fr);
        let loading = OverlayVolumeState::Loading {
            loaded: 8,
            total: 32,
        };
        assert_eq!(
            pet_loading(Some(&loading), None),
            Some((0.25, "TEP : chargement 8 / 32 images".to_owned()))
        );
        let ready = OverlayVolumeState::Ready(std::sync::Arc::new(pet_volume(true)));
        assert_eq!(pet_loading(Some(&ready), None), None);
        assert_eq!(
            pet_loading(Some(&ready), Some((1, 4))),
            Some((0.25, "Préparation de la TEP… 25 %".to_owned()))
        );
        assert_eq!(
            pet_loading(Some(&ready), Some((0, 0))),
            Some((0.0, "Préparation de la TEP… 0 %".to_owned()))
        );
        let failed = OverlayVolumeState::Failed("x".into());
        assert_eq!(pet_loading(Some(&failed), None), None);
        assert_eq!(pet_loading(None, None), None);
    }

    #[test]
    fn vrt_reduction_fits_the_texture_and_the_budget() {
        // 3 × 4096 × 4096 voxels: within 64 Mi voxels, wider than 2048.
        let wide = series(4096, 0.1, &heights(3, 1.0), json!({}));
        assert_eq!(max_texture_size(), 2048);
        assert_eq!(vrt_reduction(&wide, 0..3), [2, 2, 1]);
        set_max_texture_size(4096);
        assert_eq!(vrt_reduction(&wide, 0..3), [1, 1, 1]);
        // An unreadable size keeps the one known.
        set_max_texture_size(0);
        assert_eq!(max_texture_size(), 4096);
        set_max_texture_size(2048);
        // Small series: native.
        let small = series(8, 1.0, &heights(4, 2.0), json!({}));
        assert_eq!(vrt_reduction(&small, 0..4), [1, 1, 1]);
    }

    #[test]
    fn vrt_volume_reports_its_reduction() {
        let stack = series(8, 0.5, &heights(5, 2.5), json!({}));
        let reduced = VrtVolume::new(volume(&stack, [2, 2, 2]), &stack, 0..5);
        assert_eq!(reduced.reduction, [2, 2, 2]);
        assert_eq!(reduced.native_dims, [8, 8, 5]);
        assert_eq!(reduced.native_spacing, [0.5, 0.5, 2.5]);
        assert_eq!(
            (
                reduced.volume.cols,
                reduced.volume.rows,
                reduced.volume.slices
            ),
            (4, 4, 3)
        );
        assert!(reduced.is_reduced());
        let native = VrtVolume::new(volume(&stack, [1, 1, 1]), &stack, 0..5);
        assert_eq!(native.reduction, [1, 1, 1]);
        assert!(!native.is_reduced());
    }

    /// The phantom's grid as an MR series (Modality « MR »).
    fn mr_series(size: u16, z: &[f64]) -> ImageStack {
        series(
            size,
            1.0,
            z,
            json!({"00080060": {"vr": "CS", "Value": ["MR"]}}),
        )
    }

    /// The volume of `stack` reduced by `factors`, voxel `i` of slice `k`
    /// (native) at `value(k, i)`.
    fn filled(
        stack: &ImageStack,
        factors: [u32; 3],
        value: impl Fn(usize, usize) -> f32,
    ) -> Volume {
        let mut builder =
            VolumeBuilder::for_frames_reduced(stack, 0..stack.len(), factors, 64 << 20).unwrap();
        let size = stack
            .meta(0)
            .pixel
            .as_ref()
            .map_or(0, |p| usize::from(p.columns) * usize::from(p.rows));
        for k in 0..stack.len() {
            let frame: Vec<f32> = (0..size).map(|i| value(k, i)).collect();
            assert!(builder.insert(k, &frame));
        }
        builder.finish().unwrap()
    }

    /// `v` as the native volume of a CT 3D cell.
    fn in_3d(v: &Volume) -> VrtVolume {
        VrtVolume {
            volume: v.clone(),
            reduction: [1, 1, 1],
            native_dims: [v.cols, v.rows, v.slices],
            native_spacing: [v.col_spacing, v.row_spacing, v.slice_spacing],
            reference: None,
            max_value: None,
        }
    }

    #[test]
    fn mr_opens_in_3d() {
        let mr = mr_series(8, &heights(4, 2.0));
        assert_eq!(can_open_vrt(&mr, "MR"), Ok(()));
        assert_eq!(can_open_vrt(&mr, " mr "), Ok(()));
        // An MR localizer or a slide stays refused for that reason.
        let scout = series(
            8,
            1.0,
            &heights(4, 2.0),
            json!({
                "00080060": {"vr": "CS", "Value": ["MR"]},
                "00080008": {"vr": "CS", "Value": ["ORIGINAL", "PRIMARY", "LOCALIZER"]}
            }),
        );
        assert_eq!(can_open_vrt(&scout, "MR"), Err(VrtRefusal::Localizer));
    }

    #[test]
    fn other_modalities_are_refused() {
        set_lang(Lang::Fr);
        let stack = series(8, 1.0, &heights(4, 2.0), json!({}));
        for modality in ["PT", "US", "NM", "OT", ""] {
            let refusal = can_open_vrt(&stack, modality).unwrap_err();
            assert_eq!(refusal, VrtRefusal::NotCtOrMr, "{modality}");
            assert_eq!(refusal.message(), "3D réservée aux séries CT et IRM.");
        }
        set_lang(Lang::En);
        assert_eq!(
            VrtRefusal::NotCtOrMr.message(),
            "3D is reserved for CT and MR series."
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn too_bright_mr_is_refused() {
        set_lang(Lang::Fr);
        let stack = mr_series(8, &heights(4, 2.0));
        // One voxel beyond the largest half float: refused, never infinite in the texture.
        let bright = VrtVolume::new(
            filled(&stack, [1, 1, 1], |k, i| {
                if (k, i) == (2, 9) { 70_000.0 } else { 400.0 }
            }),
            &stack,
            0..4,
        );
        assert_eq!(bright.max_value, Some(70_000.0));
        let refusal = volume_refusal(&bright, Modality3d::Mr);
        assert_eq!(refusal, Some(VrtRefusal::OutOfRange));
        assert_eq!(
            refusal.unwrap().message(),
            "3D indisponible : valeurs hors de la plage de la 3D."
        );
        // 65504 itself is a half float.
        let at_max = VrtVolume::new(
            filled(&stack, [1, 1, 1], |k, i| {
                if (k, i) == (2, 9) { 65_504.0 } else { 400.0 }
            }),
            &stack,
            0..4,
        );
        assert_eq!(volume_refusal(&at_max, Modality3d::Mr), None);
        // As far below zero: refused too (−∞ in the texture).
        let dark = VrtVolume::new(
            filled(&stack, [1, 1, 1], |k, i| {
                if (k, i) == (1, 3) { -70_000.0 } else { 400.0 }
            }),
            &stack,
            0..4,
        );
        assert_eq!(dark.max_value, Some(70_000.0));
        assert_eq!(
            volume_refusal(&dark, Modality3d::Mr),
            Some(VrtRefusal::OutOfRange)
        );
        let at_min = VrtVolume::new(
            filled(&stack, [1, 1, 1], |k, i| {
                if (k, i) == (1, 3) { -65_504.0 } else { 400.0 }
            }),
            &stack,
            0..4,
        );
        assert_eq!(volume_refusal(&at_min, Modality3d::Mr), None);
        // A CT is never refused by its values (its 3D unchanged).
        assert_eq!(volume_refusal(&bright, Modality3d::Ct), None);
    }

    #[test]
    fn mr_without_signal_is_refused() {
        set_lang(Lang::Fr);
        let stack = mr_series(8, &heights(4, 2.0));
        let dark = VrtVolume::new(filled(&stack, [1, 1, 1], |_, _| 0.0), &stack, 0..4);
        assert_eq!(dark.reference, None);
        let refusal = volume_refusal(&dark, Modality3d::Mr);
        assert_eq!(refusal, Some(VrtRefusal::MrWithoutSignal));
        assert_eq!(
            refusal.unwrap().message(),
            "3D indisponible : IRM sans signal."
        );
        // Negative values only: no signal either.
        let negative = VrtVolume::new(filled(&stack, [1, 1, 1], |_, _| -5.0), &stack, 0..4);
        assert_eq!(
            volume_refusal(&negative, Modality3d::Mr),
            Some(VrtRefusal::MrWithoutSignal)
        );
        // With signal: opens.
        let lit = VrtVolume::new(
            filled(&stack, [1, 1, 1], |_, i| (i % 7) as f32),
            &stack,
            0..4,
        );
        assert_eq!(lit.reference, Some(6.0));
        assert_eq!(volume_refusal(&lit, Modality3d::Mr), None);
        // A CT has no reference and is never refused for it.
        let ct = series(8, 1.0, &heights(4, 2.0), json!({}));
        let air = VrtVolume::new(filled(&ct, [1, 1, 1], |_, _| 0.0), &ct, 0..4);
        assert_eq!((air.reference, air.max_value), (None, None));
        assert_eq!(volume_refusal(&air, Modality3d::Ct), None);
    }

    #[test]
    fn mr_state_starts_with_mr_soft() {
        let mr = VrtState::new("mr", Modality3d::Mr);
        assert_eq!((mr.modality, mr.preset), (Modality3d::Mr, "mr_soft"));
        assert!(mr.shading);
        assert_eq!((mr.shift, mr.opacity_scale, mr.voi), (0.0, 1.0, None));
        let ct = VrtState::new("ct", Modality3d::Ct);
        assert_eq!((ct.modality, ct.preset), (Modality3d::Ct, DEFAULT_PRESET));
        // Its settings reset to the MR's defaults.
        let mut edited = mr.clone();
        edited.select_preset("mr_bright");
        edited.shift = 0.2;
        edited.reset_settings();
        assert_eq!(edited, mr);
    }

    #[test]
    fn switching_modality_resets_the_preset() {
        let mut state = VrtState::new("mr", Modality3d::Mr);
        state.select_preset("mr_bright");
        state.shift = 0.25;
        // The same series: kept.
        assert!(!state.set_base("mr", Modality3d::Mr));
        assert_eq!((state.preset, state.shift), ("mr_bright", 0.25));
        // A CT in the cell: its default preset, never an MR one, shift in HU from 0.
        assert!(state.set_base("ct", Modality3d::Ct));
        assert_eq!(state, VrtState::new("ct", Modality3d::Ct));
        state.select_preset("skin");
        // Back to an MR: its default preset.
        assert!(state.set_base("mr", Modality3d::Mr));
        assert_eq!(state, VrtState::new("mr", Modality3d::Mr));
        assert_eq!(state.preset, "mr_soft");
    }

    #[test]
    fn mr_presets_cannot_be_selected_on_a_ct() {
        let mut ct = VrtState::new("ct", Modality3d::Ct);
        ct.shift = 40.0;
        for id in ["mr_soft", "mr_skin", "mr_bright", "mr_mip", "nope"] {
            ct.select_preset(id);
            assert_eq!((ct.preset, ct.shift), ("bone", 40.0), "{id}");
        }
        let mut mr = VrtState::new("mr", Modality3d::Mr);
        for id in ["bone", "mip", "minip", "drr", "lung"] {
            mr.select_preset(id);
            assert_eq!(mr.preset, "mr_soft", "{id}");
        }
        mr.select_preset("mr_mip");
        assert_eq!(mr.preset, "mr_mip");
        // The menus: the modality's presets, no DRR nor MinIP for an MR.
        let ids = |m| menu_presets(m).iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(
            ids(Modality3d::Mr),
            ["mr_soft", "mr_skin", "mr_bright", "mr_mip"]
        );
        assert_eq!(
            ids(Modality3d::Ct),
            oxideviewer_core::vrt::presets()
                .iter()
                .map(|p| p.id)
                .filter(|id| DRR_DRAWN || *id != "drr")
                .collect::<Vec<_>>()
        );
        set_lang(Lang::Fr);
        for p in oxideviewer_core::vrt::presets_for(Modality3d::Mr) {
            assert_eq!(preset_label(p.id), p.name, "{}", p.id);
        }
        set_lang(Lang::En);
        assert_eq!(preset_label("mr_soft"), "MR volume");
        set_lang(Lang::De);
        assert_eq!(preset_label("mr_bright"), "MR-Hyperintensitäten");
        set_lang(Lang::Fr);
    }

    #[test]
    fn mr_params_are_scaled_by_the_reference() {
        let stack = mr_series(8, &heights(4, 2.0));
        let v = VrtVolume::new(filled(&stack, [1, 1, 1], |_, _| 1200.0), &stack, 0..4);
        assert_eq!(v.reference, Some(1200.0));
        let soft = preset("mr_soft").unwrap().scaled(1200.0);
        let mut state = VrtState::new("mr", Modality3d::Mr);
        let p = state.params(&v, false);
        assert_eq!(p.mode, Mode::Composite);
        assert_eq!(p.lut, bake_lut(&soft.tf, 1.0, LUT_SIZE));
        // A shift of 10 % of H: every point + 120.
        state.shift = 0.1;
        let shifted = state.params(&v, false);
        assert_eq!(
            shifted.lut,
            bake_lut(&soft.tf.shifted(120.0), 1.0, LUT_SIZE)
        );
        assert_eq!(shifted.lut.min_hu, 120.0 - 1.0);
        // The MIP window: [0, H], moved by the shift.
        state.select_preset("mr_mip");
        let p = state.params(&v, false);
        assert_eq!(
            (p.mode, p.voi.center, p.voi.width),
            (Mode::Mip, 600.0, 1200.0)
        );
        state.shift = 0.1;
        assert_eq!(state.params(&v, false).voi.center, 720.0);
        assert_eq!(
            state.shown_window(v.reference).map(|w| w.center),
            Some(720.0)
        );
        // A drag keeps the window in absolute values: 1200 wide, 512 px add its width.
        state.apply_tf_drag(512.0, 0.0, v.reference);
        let window = state.params(&v, false).voi;
        assert_eq!((window.center, window.width), (720.0, 2400.0));
        assert_eq!(state.voi.map(|w| w.center), Some(600.0));
        // A composite drag: 0.1 % of H per pixel, within ± 50 %.
        state.select_preset("mr_soft");
        state.apply_tf_drag(120.0, 0.0, v.reference);
        assert!((state.shift - 0.12).abs() < 1e-6);
        assert_eq!(shift_text(state.shift, Modality3d::Mr), "+12 %");
        state.apply_tf_drag(5000.0, 0.0, v.reference);
        assert_eq!(state.shift, MAX_SHIFT_MR);
        state.apply_tf_drag(-50_000.0, 0.0, v.reference);
        assert_eq!(state.shift, -MAX_SHIFT_MR);
        assert_eq!(shift_text(-0.5, Modality3d::Mr), "-50 %");
        assert_eq!(shift_text(37.0, Modality3d::Ct), "+37 HU");
        assert_eq!(max_shift(Modality3d::Ct), MAX_SHIFT);
        assert_eq!(max_shift(Modality3d::Mr), MAX_SHIFT_MR);
    }

    #[test]
    fn an_mr_without_its_reference_is_neither_dragged_nor_windowed() {
        // Before `H` is known (or of an MR without signal), a right drag
        // must not store a window computed with a made-up `H`.
        let mut state = VrtState::new("mr", Modality3d::Mr);
        state.select_preset("mr_mip");
        state.apply_tf_drag(512.0, 64.0, None);
        assert_eq!(state.voi, None);
        assert_eq!(state.shown_window(None), None);
        state.select_preset("mr_soft");
        state.apply_tf_drag(120.0, -50.0, None);
        assert_eq!((state.shift, state.opacity_scale), (0.0, 1.0));
        // Once known, the same drag works.
        state.select_preset("mr_mip");
        state.apply_tf_drag(512.0, 0.0, Some(1200.0));
        assert_eq!(state.voi.map(|w| w.width), Some(2400.0));
        assert!(state.shown_window(Some(1200.0)).is_some());
    }

    /// `VrtState::params` of a CT as it was before MR series: the oracle of `ct_params_are_unchanged`.
    fn params_before_mr(s: &VrtState, volume: &Volume, interactive: bool) -> RenderParams {
        let mut preset = preset(s.preset).unwrap();
        preset.tf = preset.tf.shifted(s.shift);
        let mut params = RenderParams::for_preset(&preset, volume, s.step_mm(volume, interactive));
        if s.opacity_scale != 1.0 {
            params.lut = bake_lut(&preset.tf, s.opacity_scale, LUT_SIZE);
        }
        let shift = if preset.mode == Mode::Drr {
            0.0
        } else {
            f64::from(s.shift)
        };
        if preset.mode != Mode::Composite
            && let Some(window) = s.voi.or(preset.voi).map(|w| VoiWindow {
                center: w.center + shift,
                ..w
            })
        {
            params.voi = window;
        }
        if preset.mode == Mode::Drr {
            params.drr_shift = s.shift;
        }
        params.shading.enabled = s.shading;
        if let Some(crop) = s.crop {
            params.crop = crop;
        }
        params
    }

    #[test]
    fn ct_params_are_unchanged() {
        let stack = series(8, 1.0, &heights(4, 2.0), json!({}));
        let v = VrtVolume::new(
            filled(&stack, [1, 1, 1], |k, i| {
                (k * 64 + i) as f32 * 20.0 - 1024.0
            }),
            &stack,
            0..4,
        );
        let crop = CropBox {
            min: [1.0, 2.0, 0.5],
            max: [6.0, 5.0, 5.5],
        };
        let window = VoiWindow {
            center: -300.0,
            width: 1500.0,
            function: VoiFunction::Linear,
        };
        let mut compared = 0;
        for p in oxideviewer_core::vrt::presets() {
            for shift in [0.0, -250.0, 37.5, MAX_SHIFT] {
                for opacity in [1.0, 0.4, 1.7] {
                    for voi in [None, Some(window)] {
                        for interactive in [false, true] {
                            let mut state = VrtState::new("ct", Modality3d::Ct);
                            state.select_preset(p.id);
                            assert_eq!(state.preset, p.id);
                            state.shift = shift;
                            state.opacity_scale = opacity;
                            state.voi = voi;
                            state.shading = !interactive;
                            state.crop = interactive.then_some(crop);
                            state.quality = if interactive {
                                Quality::Fine
                            } else {
                                Quality::Normal
                            };
                            assert_eq!(
                                state.params(&v, interactive),
                                params_before_mr(&state, &v.volume, interactive),
                                "{} {shift} {opacity} {voi:?} {interactive}",
                                p.id
                            );
                            compared += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(compared, 9 * 4 * 3 * 2 * 2);
    }

    #[test]
    fn reference_of_a_reduced_volume() {
        // One bright voxel of 1000 in each 2 × 2 block, the others at 0: the
        // reduced volume's blocks are 250, and so is its H (the texture's values).
        let stack = mr_series(8, &heights(4, 2.0));
        let bright = |_: usize, i: usize| {
            let (col, row) = (i % 8, i / 8);
            if col % 2 == 0 && row % 2 == 0 {
                1000.0
            } else {
                0.0
            }
        };
        let native = VrtVolume::new(filled(&stack, [1, 1, 1], bright), &stack, 0..4);
        assert_eq!(native.reference, Some(1000.0));
        let reduced = VrtVolume::new(filled(&stack, [2, 2, 1], bright), &stack, 0..4);
        assert!(reduced.is_reduced());
        assert_eq!(reduced.reference, Some(250.0));
        assert_eq!(reduced.max_value, Some(250.0));
        assert_eq!(
            reduced.reference,
            oxideviewer_core::vrt::reference_intensity(reduced.volume.values())
        );
        // Its preset follows: « IRM volume » opaque from 0.25 H = 62.5.
        let state = VrtState::new("mr", Modality3d::Mr);
        let p = state.params(&reduced, false);
        let soft = preset("mr_soft").unwrap().scaled(250.0);
        assert_eq!(p.lut, bake_lut(&soft.tf, 1.0, LUT_SIZE));
        assert_eq!(volume_refusal(&reduced, Modality3d::Mr), None);
    }

    /// The phantom's grid as an MR series with `bits` bits stored.
    fn mr_bits(bits: u16) -> ImageStack {
        series(
            8,
            1.0,
            &heights(4, 2.0),
            json!({
                "00080060": {"vr": "CS", "Value": ["MR"]},
                "00280101": {"vr": "US", "Value": [bits]}
            }),
        )
    }

    #[test]
    fn metadata_bound_settles_the_range_without_a_scan() {
        // 12 bits stored, no rescale: at most 4095, the planes are never scanned.
        let stack = mr_bits(12);
        assert_eq!(vrt_watch(&stack, 0..4), (false, true));
        // Even a (forged) value beyond the texture is not looked for.
        let forged = VrtVolume::new(
            filled(&stack, [1, 1, 1], |k, i| {
                if (k, i) == (1, 3) { 70_000.0 } else { 400.0 }
            }),
            &stack,
            0..4,
        );
        assert_eq!((forged.reference, forged.max_value), (Some(400.0), None));
        assert_eq!(volume_refusal(&forged, Modality3d::Mr), None);
        // A rescale that could exceed 65504: watched again.
        let rescaled = series(
            8,
            1.0,
            &heights(4, 2.0),
            json!({
                "00080060": {"vr": "CS", "Value": ["MR"]},
                "00280101": {"vr": "US", "Value": [12]},
                "00281053": {"vr": "DS", "Value": [20.0]}
            }),
        );
        assert_eq!(vrt_watch(&rescaled, 0..4), (true, true));
        // A CT gathers nothing.
        let ct = series(8, 1.0, &heights(4, 2.0), json!({}));
        assert_eq!(vrt_watch(&ct, 0..4), (false, false));
        assert_eq!(vrt_watch(&stack, 2..2), (false, false));
    }

    #[test]
    fn bound_above_the_texture_with_values_within_is_accepted() {
        // 16 bits stored: up to 65535, so the largest value is tracked.
        let stack = mr_bits(16);
        assert_eq!(vrt_watch(&stack, 0..4), (true, true));
        let v = VrtVolume::new(
            filled(&stack, [1, 1, 1], |k, i| {
                if (k, i) == (3, 63) { 65_504.0 } else { 900.0 }
            }),
            &stack,
            0..4,
        );
        assert_eq!(v.max_value, Some(65_504.0));
        assert_eq!(volume_refusal(&v, Modality3d::Mr), None);
        // One value above: refused.
        let over = VrtVolume::new(
            filled(&stack, [1, 1, 1], |k, i| {
                if (k, i) == (0, 0) { 65_520.0 } else { 900.0 }
            }),
            &stack,
            0..4,
        );
        assert_eq!(over.max_value, Some(65_520.0));
        assert_eq!(
            volume_refusal(&over, Modality3d::Mr),
            Some(VrtRefusal::OutOfRange)
        );
    }

    #[test]
    fn planes_gathered_as_frames_arrive_give_the_whole_volume_s_values() {
        // A reduced MR built in any order, its planes seen by the frame sink's rule.
        let stack = series(
            8,
            1.0,
            &heights(9, 2.0),
            json!({"00080060": {"vr": "CS", "Value": ["MR"]}}),
        );
        let value = |k: usize, i: usize| ((k * 131 + i * 17) % 997) as f32 - 50.0;
        let mut builder =
            VolumeBuilder::for_frames_reduced(&stack, 0..9, [2, 2, 2], 64 << 20).unwrap();
        let mut stats = PlaneStats::new(builder.dims(), true, true);
        for k in [8, 3, 0, 5, 1, 7, 2, 6, 4] {
            let frame: Vec<f32> = (0..64).map(|i| value(k, i)).collect();
            assert!(builder.insert(k, &frame));
            stats.after_insert(&builder, k);
        }
        let volume = builder.finish().unwrap();
        let whole = VrtVolume::new(volume.clone(), &stack, 0..9);
        let built = VrtVolume::from_stats(volume, &stack, 0..9, stats);
        assert!(built.is_reduced());
        assert_eq!(built.reference, whole.reference);
        assert_eq!(
            built.reference,
            oxideviewer_core::vrt::reference_intensity(built.volume.values())
        );
        let largest = built
            .volume
            .values()
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!(
            (built.max_value, whole.max_value),
            (Some(largest), Some(largest))
        );
    }

    #[test]
    fn shift_text_never_reads_minus_zero() {
        assert_eq!(shift_text(-0.0, Modality3d::Mr), "+0 %");
        assert_eq!(shift_text(-0.004, Modality3d::Mr), "+0 %");
        assert_eq!(shift_text(0.004, Modality3d::Mr), "+0 %");
        assert_eq!(shift_text(-0.006, Modality3d::Mr), "-1 %");
        assert_eq!(shift_text(0.12, Modality3d::Mr), "+12 %");
        assert_eq!(shift_text(-0.0, Modality3d::Ct), "+0 HU");
        assert_eq!(shift_text(-0.3, Modality3d::Ct), "+0 HU");
        assert_eq!(shift_text(-12.0, Modality3d::Ct), "-12 HU");
    }

    #[test]
    fn unreadable_slices_name_ct_only_for_a_ct() {
        set_lang(Lang::Fr);
        let ct = series(8, 1.0, &heights(4, 2.0), json!({}));
        assert_eq!(unreadable_vrt(&ct, 2), "2 coupes CT illisibles");
        assert_eq!(unreadable_vrt(&mr_bits(16), 2), "2 coupes illisibles");
        set_lang(Lang::En);
        assert_eq!(unreadable_vrt(&mr_bits(16), 3), "3 unreadable slices");
        set_lang(Lang::De);
        assert_eq!(unreadable_vrt(&mr_bits(16), 3), "3 unlesbare Schichten");
        set_lang(Lang::Fr);
    }
}
