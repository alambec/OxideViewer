//! One image viewport bound to a series: WebGL canvas, mouse interactions,
//! overlays, orientation markers and scale bar.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::annotation::roi::hit_outline;
use oxideviewer_core::annotation::{AnnotationKind, hit_handle, image_to_world, is_degenerate};
use oxideviewer_core::camera::{Camera2D, drag_window};
use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::fusion::{
    FusedSlice, SlabFusion, fused_slab_grid, fused_slice, fusion_sample, value_at,
};
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::image::{ColorAdjust, VoiFunction, VoiWindow};
use oxideviewer_core::kos::KeyObjectTitle;
use oxideviewer_core::mpr::{Slab, SlabMode};
use oxideviewer_core::overlay::{OverlayText, overlay_text, scale_bar};
use oxideviewer_core::pr::{
    ImagePresentation, Notice, PresentationState, PresentationSummary, camera_rotation,
    display_inverted, overlay_labels, pr_camera, shutter_mask, shutter_rgb,
};
use oxideviewer_core::reference::{ImageRect, reference_line, reference_slab_lines};
use oxideviewer_core::rtdose::DoseUnits;
use oxideviewer_core::seg::paint::{fill_polygon, fill_rect, flood_fill, paint_segment};
use oxideviewer_core::seg::{Labelmap, PaintContext, PaintMode, ThresholdRange};
use oxideviewer_core::stack::{ImageStack, orientation_labels};
use oxideviewer_core::study::{InstanceMeta, Photometric};
use send_wrapper::SendWrapper;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{PointerEvent, ResizeObserver, WheelEvent};

use crate::annotations::{Annotation, AnnotationStore};
use crate::components::annotation_layer::{AnnotationLayer, LayerView};
use crate::components::color_scale::ColorScale;
use crate::components::dose_menu::DoseControls;
use crate::components::isodose_layer::{IsodoseLayer, IsodoseSource};
use crate::components::isodose_legend::{IsodoseLegend, LegendRow};
use crate::components::key_image_badge::KeyImageBadge;
use crate::components::pet_menu::PetControls;
use crate::components::presentation_layer::{PresentationLayer, drawn_count};
use crate::components::presentation_menu::PresentationMenu;
use crate::components::rt_layer::{RtHover, RtLayer, RtSections, SectionKey, hover_at};
use crate::data::{DecodedFrame, SeriesStore, SlabFrame};
use crate::dose::{
    DoseDisplay, DoseMode, DoseOverlay, DoseStyle, DoseUnitChoice, DoseVolumeState,
    display_level_label, display_thresholds, dose_attr, format_percent_1, format_signed,
    format_signed_percent, line_color, line_label, source_text, unit_label, wash_band_gy,
    wash_window_after_drag, wash_window_gy,
};
use crate::format::{colour_probe_text, pixel_value_text, slab_value_text};
use crate::fusion::{
    PetDisplay, PetMode, PetVolumeState, alone_initial_voi, fusion_window, scale_attr,
    window_after_drag,
};
use crate::i18n::{overlay_line, tr, trf};
use crate::key_images::{KeyImageStore, image_key};
use crate::keymap::{KeyAction, hinted};
use crate::presentations::{referenced_slices, voi_update, window_not_rescaled};
use crate::render::{FrameKey, FusionLayer, GlRenderer, LabelLayer, PlaneKey};
use crate::rtstruct::{RtSettings, StructureSet};
use crate::segmentation::{
    FractionDisplay, HeatPixels, SegToolSettings, SegmentationState, color_lut,
};
use crate::sr_links::Highlight;
use crate::touch::{Gesture, TouchConfig, TouchTracker};
use crate::trace::{self, CONTOUR_STEP_PX, Input, Place, Trace};
use oxideviewer_core::seg::project::labels_on_plane;
use oxideviewer_core::vrt::mask::{NativeGrid, native_grid};

/// What the left mouse button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum Tool {
    #[default]
    WindowLevel,
    Pan,
    Zoom,
    StackScroll,
    /// Paints the active segment.
    Brush,
    /// Erases the active segment.
    Eraser,
    /// Paints the active segment where values are in the threshold range.
    ThresholdBrush,
    /// Fills a rectangle with the active segment.
    Scissors,
    /// Flood-fills a region with the active segment.
    Fill,
    /// Fills the closed contour drawn freehand (erases with Shift).
    Contour,
    /// Measures the distance between two points.
    Length,
    /// Measures the angle between two segments.
    Angle,
    /// Statistics in an ellipse.
    EllipseRoi,
    /// Statistics in a rectangle.
    RectangleRoi,
    /// Value at a point.
    Probe,
    /// Arrow with a text.
    Arrow,
    /// Cobb angle: two segments, each drawn by a drag.
    Cobb,
    /// Polygonal ROI: a click per vertex, closed by a double-click or Enter.
    Polygon,
    /// Freehand ROI: one drag, closed on release.
    Freehand,
    /// Length of several segments: a click per vertex, finished by a
    /// double-click or Enter.
    Polyline,
    /// Moves the MPR crosshair (and the other planes) to the clicked point.
    Crosshair,
}

impl Tool {
    /// Every tool, the toolbar's first in its order, then the segmentation panel's.
    pub const ALL: [Tool; 21] = [
        Tool::WindowLevel,
        Tool::Pan,
        Tool::Zoom,
        Tool::StackScroll,
        Tool::Crosshair,
        Tool::Length,
        Tool::EllipseRoi,
        Tool::Probe,
        Tool::Angle,
        Tool::Cobb,
        Tool::Polyline,
        Tool::RectangleRoi,
        Tool::Polygon,
        Tool::Freehand,
        Tool::Arrow,
        Tool::Brush,
        Tool::Eraser,
        Tool::ThresholdBrush,
        Tool::Scissors,
        Tool::Fill,
        Tool::Contour,
    ];

    /// Stable id: the suffix of its button's `data-testid` (`tool-{id}`), also the
    /// preferences' (`"tool": "length"`) and the key table's (`tool-length`).
    pub fn id(self) -> &'static str {
        match self {
            Tool::WindowLevel => "wl",
            Tool::Pan => "pan",
            Tool::Zoom => "zoom",
            Tool::StackScroll => "scroll",
            Tool::Crosshair => "crosshair",
            Tool::Length => "length",
            Tool::EllipseRoi => "ellipse",
            Tool::Probe => "probe",
            Tool::Angle => "angle",
            Tool::Cobb => "cobb",
            Tool::Polyline => "polyline",
            Tool::RectangleRoi => "rectangle",
            Tool::Polygon => "polygon",
            Tool::Freehand => "freehand",
            Tool::Arrow => "arrow",
            Tool::Brush => "brush",
            Tool::Eraser => "eraser",
            Tool::ThresholdBrush => "threshold",
            Tool::Scissors => "scissors",
            Tool::Fill => "fill",
            Tool::Contour => "contour",
        }
    }

    pub fn from_id(id: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.id() == id)
    }

    /// French source of its name, as its button says it (`tr`).
    pub fn label(self) -> &'static str {
        match self {
            Tool::WindowLevel => "Fenêtrage",
            Tool::Pan => "Déplacer",
            Tool::Zoom => "Zoom",
            Tool::StackScroll => "Défiler",
            Tool::Crosshair => "Croix",
            Tool::Length => "Longueur",
            Tool::EllipseRoi => "Ellipse",
            Tool::Probe => "Sonde",
            Tool::Angle => "Angle",
            Tool::Cobb => "Angle de Cobb",
            Tool::Polyline => "Polyligne",
            Tool::RectangleRoi => "Rectangle",
            Tool::Polygon => "Polygone",
            Tool::Freehand => "Main levée",
            Tool::Arrow => "Flèche",
            Tool::Brush => "Pinceau",
            Tool::Eraser => "Gomme",
            Tool::ThresholdBrush => "Seuil",
            Tool::Scissors => "Ciseaux",
            Tool::Fill => "Remplir",
            Tool::Contour => "Crayon",
        }
    }

    /// Whether the viewer may open with it (user preferences, BF-28): a navigation or
    /// measurement tool; neither a segmentation tool (it needs a layer) nor the
    /// crosshair (it needs an MPR).
    pub fn is_default_candidate(self) -> bool {
        !self.is_segmentation() && self != Tool::Crosshair
    }

    /// Whether a key may choose it (BF-28): the toolbar's tools.
    pub fn is_toolbar(self) -> bool {
        !self.is_segmentation()
    }

    pub fn is_segmentation(self) -> bool {
        matches!(
            self,
            Tool::Brush
                | Tool::Eraser
                | Tool::ThresholdBrush
                | Tool::Scissors
                | Tool::Fill
                | Tool::Contour
        )
    }

    pub fn is_annotation(self) -> bool {
        self.annotation_kind().is_some()
    }

    pub(crate) fn annotation_kind(self) -> Option<AnnotationKind> {
        Some(match self {
            Tool::Length => AnnotationKind::Length,
            Tool::Angle => AnnotationKind::Angle,
            Tool::EllipseRoi => AnnotationKind::EllipseRoi,
            Tool::RectangleRoi => AnnotationKind::RectangleRoi,
            Tool::Probe => AnnotationKind::Probe,
            Tool::Arrow => AnnotationKind::Arrow,
            Tool::Cobb => AnnotationKind::CobbAngle,
            Tool::Polygon => AnnotationKind::PolygonRoi,
            Tool::Freehand => AnnotationKind::FreehandRoi,
            Tool::Polyline => AnnotationKind::Polyline,
            _ => return None,
        })
    }

    /// Measurement tools drawing through a trace (`crate::trace`).
    pub fn is_traced(self) -> bool {
        self.annotation_kind().is_some_and(trace::is_traced)
    }

    /// Tools that only change the view (window, camera, slice).
    pub fn is_navigation(self) -> bool {
        matches!(
            self,
            Tool::WindowLevel | Tool::Pan | Tool::Zoom | Tool::StackScroll
        )
    }

    fn uses_brush(self) -> bool {
        matches!(self, Tool::Brush | Tool::Eraser | Tool::ThresholdBrush)
    }
}

/// Distance (CSS pixels) within which a press grabs an annotation handle.
pub(crate) const HANDLE_TOLERANCE_PX: f64 = 6.0;
/// The same for a finger, which covers and hides the handle.
pub(crate) const TOUCH_HANDLE_TOLERANCE_PX: f64 = 18.0;
/// Vertical travel of two fingers per slice.
const TOUCH_SCROLL_PX: f64 = 15.0;
/// Shorter drags do not create a two-point annotation.
const MIN_DRAG_PX: f64 = 3.0;
/// Largest move, in CSS pixels, between press and release that is still a
/// click (selecting the RT structure under the pointer).
const CLICK_SLOP_PX: f64 = 3.0;

/// Screen pixels of vertical drag per slice with the stack scroll tool.
const SCROLL_DRAG_PX: f64 = 20.0;
/// Target length of the scale bar, in CSS pixels.
const SCALE_BAR_PX: f64 = 100.0;

/// Shutter masks kept per viewport.
const SHUTTER_CACHE: usize = 8;
/// Resampled PET grids kept per viewport (a few kB each).
const FUSED_CACHE: usize = 64;
/// Trilinear samples of a projected PET (`fusion::fused_slab_grid`) computed at once; beyond,
/// by rows, at most `FUSED_STEP_SAMPLES` per task (measured for BF-04:
/// 2¹⁸ samples ≈ 5 ms in wasm).
const FUSED_BLOCK_SAMPLES: u64 = 1 << 20;
const FUSED_STEP_SAMPLES: u64 = 1 << 18;

/// The word after a value read on a slab image (BF-04): « MIP », « MinIP », « moy. ».
fn slab_mode_word(mode: SlabMode) -> &'static str {
    match mode {
        SlabMode::Mip => "MIP",
        SlabMode::MinIp => "MinIP",
        SlabMode::Mean => tr("moy."),
    }
}

/// `data-slab` of a viewport (BF-04): `mip:20`, `minip:5`, `mean:7.5`.
pub fn slab_attr(slab: &Slab) -> String {
    let mode = match slab.mode {
        SlabMode::Mip => "mip",
        SlabMode::MinIp => "minip",
        SlabMode::Mean => "mean",
    };
    let t = format!("{:.1}", slab.thickness_mm);
    format!("{mode}:{}", t.strip_suffix(".0").unwrap_or(&t))
}

/// Segmentation labels of the fused PET last resampled on a plane of this viewport.
#[derive(Debug, Clone, PartialEq)]
struct PetLabelsKey {
    series: String,
    layer: u32,
    /// `SegmentationState::version` when resampled.
    edit: u64,
    plane: PlaneKey,
}

/// Planes of PET labels kept per viewport (the image shown, and a few before it).
const PET_LABELS_KEPT: usize = 8;

/// The grid of the PET of `pet_store` (`None` when its images make no volume), computed once
/// per series.
fn pet_grid_of(
    cache: StoredValue<Option<(String, Option<NativeGrid>)>>,
    pet_store: &SeriesStore,
) -> Option<NativeGrid> {
    let uid = pet_store.series_uid();
    if let Some(grid) = cache.with_value(|c| {
        c.as_ref()
            .filter(|(series, _)| series == uid)
            .map(|(_, grid)| *grid)
    }) {
        return grid;
    }
    let stack = pet_store.stack_untracked()?.ok()?;
    let grid = native_grid(&stack, 0..stack.len()).ok();
    cache.set_value(Some((uid.to_owned(), grid)));
    grid
}

/// What a cell shows of its slab (BF-04): the slab, its frames ready and wanted, and whether
/// the projection is drawn (else the central frame is, while frames are missing or being
/// combined).
#[derive(Debug, Clone, Copy, PartialEq)]
struct SlabShown {
    slab: Slab,
    ready: usize,
    wanted: usize,
    projected: bool,
}

/// Draws kept for the debug metrics.
const STATS_WINDOW: usize = 64;

/// Rolling draw metrics shown with `?debug=1`.
#[derive(Debug, Clone, Default)]
struct DrawStats {
    /// CPU time of each draw call.
    durations: std::collections::VecDeque<f64>,
    /// Time from the user input that caused a draw to the end of that draw.
    latencies: std::collections::VecDeque<f64>,
}

fn push_bounded(queue: &mut std::collections::VecDeque<f64>, value: f64) {
    if queue.len() == STATS_WINDOW {
        queue.pop_front();
    }
    queue.push_back(value);
}

impl DrawStats {
    /// Records a draw from `start` to `end`, caused by an input at `input_at`.
    fn record(&mut self, start: f64, end: f64, input_at: Option<f64>) {
        push_bounded(&mut self.durations, end - start);
        if let Some(t) = input_at {
            push_bounded(&mut self.latencies, end - t);
        }
    }

    /// Mean CPU time of a draw call, in milliseconds.
    fn mean_draw_ms(&self) -> f64 {
        if self.durations.is_empty() {
            0.0
        } else {
            self.durations.iter().sum::<f64>() / self.durations.len() as f64
        }
    }

    /// Mean input-to-display latency over the window, in milliseconds.
    fn mean_latency_ms(&self) -> f64 {
        if self.latencies.is_empty() {
            0.0
        } else {
            self.latencies.iter().sum::<f64>() / self.latencies.len() as f64
        }
    }

    /// Worst input-to-display latency over the window, in milliseconds.
    fn max_latency_ms(&self) -> f64 {
        self.latencies.iter().copied().fold(0.0, f64::max)
    }
}

pub(crate) fn now_ms() -> f64 {
    window().performance().map_or(0.0, |p| p.now())
}

/// The workspace's crosshair (MPR planes, 3D): a patient point and the space
/// it lies in (`SeriesStore::patient_space` of the series it was set on), so
/// that a view of another frame of reference does not take it for its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Crosshair {
    pub point: Vec3,
    pub space: Option<String>,
}

impl Crosshair {
    /// `point`, set on a view of `store`.
    pub fn on(store: &SeriesStore, point: Vec3) -> Crosshair {
        Crosshair {
            point,
            space: store.patient_space(),
        }
    }

    /// Whether the crosshair moves and marks the views of `store`: the same
    /// patient space, unless one is not known yet (BF-06: never from one
    /// frame of reference to another, e.g. the MPR of a prior study).
    pub fn reaches(&self, store: &SeriesStore) -> bool {
        same_space(self.space.as_deref(), store.patient_space().as_deref())
    }
}

/// Two patient spaces (`SeriesStore::patient_space`) the crosshair joins:
/// equal, or one unknown.
pub fn same_space(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// Image shown in the active viewport, whose intersection with the image of
/// the other viewports is drawn as a reference line.
#[derive(Debug, Clone, PartialEq)]
pub struct ReferenceSource {
    pub series_uid: String,
    /// The study of its series (BF-06): across studies, lines need one
    /// known frame of reference.
    pub study_uid: Option<String>,
    pub frame_of_reference_uid: Option<String>,
    /// Reconstructed MPR plane (the crosshair already relates those).
    pub mpr: bool,
    pub image: ImageRect,
    /// Thickness of the slab the image shows (BF-04), in mm: the other viewports draw its
    /// bounds about the line.
    pub slab_mm: Option<f64>,
}

/// Where the active image cuts another one: its line and, for a slab, the lines of its bounds
/// at ±thickness / 2 (`reference_slab_lines`), as patient-space points.
#[derive(Debug, Clone, PartialEq)]
pub struct ReferenceLines {
    pub line: (Vec3, Vec3),
    pub slab: [Option<(Vec3, Vec3)>; 2],
}

impl ReferenceSource {
    /// Image `slice` of `stack`, a series of study `study_uid`, if it has a geometry.
    pub fn new(
        series_uid: &str,
        study_uid: Option<&str>,
        stack: &ImageStack,
        slice: usize,
        mpr: bool,
    ) -> Option<Self> {
        let index = slice.min(stack.len().checked_sub(1)?);
        let meta = stack.meta(index);
        let pixel = meta.pixel.as_ref()?;
        Some(ReferenceSource {
            series_uid: series_uid.to_owned(),
            study_uid: study_uid.filter(|s| !s.is_empty()).map(str::to_owned),
            frame_of_reference_uid: meta.frame_of_reference_uid.clone(),
            mpr,
            image: ImageRect {
                plane: stack.plane(index)?,
                cols: usize::from(pixel.columns),
                rows: usize::from(pixel.rows),
            },
            slab_mm: None,
        })
    }

    /// The same image seen through a slab of `thickness` mm (`None`: a thin image).
    pub fn with_slab(self, thickness_mm: Option<f64>) -> Self {
        ReferenceSource {
            slab_mm: thickness_mm,
            ..self
        }
    }

    /// Where this image cuts image `slice` of `stack`, shown by a viewport of
    /// series `series_uid` of study `study_uid`, if they are related: its line, and those of
    /// its slab's bounds.
    pub fn lines_on(
        &self,
        series_uid: &str,
        study_uid: Option<&str>,
        stack: &ImageStack,
        slice: usize,
        mpr: bool,
    ) -> Option<ReferenceLines> {
        let target = self.target(series_uid, study_uid, stack, slice, mpr)?;
        let line = reference_line(&self.image, &target.image)?;
        let slab = self.slab_mm.map_or([None, None], |t| {
            reference_slab_lines(&self.image, t, &target.image)
        });
        Some(ReferenceLines { line, slab })
    }

    /// Image `slice` of `stack` as a target of this one's lines, if they are related: not
    /// the same series, not two MPR planes; in one study, the same frame of reference when
    /// both say one; across two studies (BF-06), the same frame of reference, known on both
    /// sides: a line never goes from one frame to another.
    fn target(
        &self,
        series_uid: &str,
        study_uid: Option<&str>,
        stack: &ImageStack,
        slice: usize,
        mpr: bool,
    ) -> Option<ReferenceSource> {
        if series_uid == self.series_uid || (mpr && self.mpr) {
            return None;
        }
        let target = ReferenceSource::new(series_uid, study_uid, stack, slice, mpr)?;
        let other_study = matches!(
            (&self.study_uid, &target.study_uid),
            (Some(a), Some(b)) if a != b
        );
        match (&self.frame_of_reference_uid, &target.frame_of_reference_uid) {
            (Some(a), Some(b)) if a != b => return None,
            (Some(_), Some(_)) => {}
            _ if other_study => return None,
            _ => {}
        }
        Some(target)
    }
}

/// What the window synchronisation copies from the active cell to another:
/// the window between grey images of one modality, the brightness and
/// contrast between colour images, never one to the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSync {
    Window,
    Colour,
    Nothing,
}

pub fn window_sync(source_colour: bool, target_colour: bool, same_modality: bool) -> WindowSync {
    match (source_colour, target_colour) {
        (true, true) => WindowSync::Colour,
        (false, false) if same_modality => WindowSync::Window,
        _ => WindowSync::Nothing,
    }
}

/// Display state of a viewport; `None` until the first frame is known.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ViewState {
    /// Number of frames in the stack (0 until known).
    pub len: usize,
    pub slice: Option<usize>,
    /// In device pixels.
    pub camera: Option<Camera2D>,
    pub voi: Option<VoiWindow>,
    /// Brightness and contrast of a colour image (its `voi` does nothing).
    pub color: ColorAdjust,
    pub invert: bool,
    /// The user zoomed or panned: keep the camera on resize.
    pub user_camera: bool,
    /// The user chose the window (drag, synchronisation): a presentation
    /// state no longer sets it.
    pub user_voi: bool,
    /// The user rotated or flipped the image: a presentation state's camera
    /// keeps that orientation.
    pub user_orientation: bool,
    /// The user set the brightness or contrast of a colour image.
    pub user_color: bool,
    /// Projection thickness chosen in the « Épaisseur » menu (BF-04): kept by `reset` (`R`),
    /// dropped with the rest of the state when the cell gets another series.
    pub slab: Option<Slab>,
}

impl ViewState {
    /// Moves `delta` slices, staying inside the stack.
    pub fn step(&mut self, delta: i64) {
        if self.len == 0 {
            return;
        }
        let current = self.slice.unwrap_or(0) as i64;
        self.slice = Some((current + delta).clamp(0, self.len as i64 - 1) as usize);
    }

    /// Shows `slice` of a stack of `len` images (0 = not known yet), clamped
    /// against that stack even if the cell still held another series' length.
    pub fn show_slice(&mut self, slice: usize, len: usize) {
        if len > 0 {
            self.len = len;
        }
        self.slice = Some(slice);
        self.step(0);
    }

    /// Next slice, back to the first after the last (cine).
    pub fn advance_wrapping(&mut self) {
        if self.len > 0 {
            self.slice = Some((self.slice.unwrap_or(0) + 1) % self.len);
        }
    }

    /// Previous slice, on to the last before the first (cine played backwards).
    pub fn retreat_wrapping(&mut self) {
        if self.len > 0 {
            self.slice = Some((self.slice.unwrap_or(0) + self.len - 1) % self.len);
        }
    }

    /// Initial window, zoom and orientation; the slice and the slab are kept.
    pub fn reset(&mut self) {
        *self = ViewState {
            len: self.len,
            slice: self.slice,
            slab: self.slab,
            ..ViewState::default()
        };
    }
}

/// The one reset of a cell, for `R`, the toolbar's « Réinitialiser » and a double tap with a
/// navigation tool: its `ViewState` (`ViewState::reset`: slice and slab kept), the
/// orientation of the base `mpr_base` of the MPR plane it shows (EF-04.4), the PET's window and
/// opacity and the dose wash's window and opacity (tables, levels and visibility kept).
pub fn reset_cell(
    state: RwSignal<ViewState>,
    mpr_base: Option<&str>,
    orientations: Option<crate::mpr_orientations::MprOrientations>,
    pet: RwSignal<Option<PetDisplay>>,
    dose: RwSignal<Option<DoseDisplay>>,
) {
    state.update(ViewState::reset);
    if let (Some(base), Some(orientations)) = (mpr_base, orientations) {
        orientations.reset(base);
    }
    if pet.with_untracked(Option::is_some) {
        pet.update(|d| {
            if let Some(d) = d {
                d.window = None;
                d.opacity = crate::fusion::DEFAULT_OPACITY;
            }
        });
    }
    if dose.with_untracked(Option::is_some) {
        dose.update(|d| {
            if let Some(d) = d {
                d.window_pct = None;
                d.opacity = crate::dose::DEFAULT_DOSE_OPACITY;
            }
        });
    }
}

/// The base series of the MPR plane `store` shows, `None` for an acquired series.
pub fn mpr_base_of(store: &SeriesStore) -> Option<String> {
    store
        .mpr()
        .map(|_| store.source_store().series_uid().to_owned())
}

/// What a press on an annotation of the slice grabbed.
#[derive(Debug, Clone, Copy)]
enum Edit {
    /// The point of that index.
    Vertex(u32, usize),
    /// A freehand region, by its outline: moved whole, `last` the patient
    /// point under the pointer at the previous move.
    Whole { id: u32, last: Vec3 },
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    tool: Tool,
    last: (f64, f64),
    /// Pointer position when the drag started, in device pixels of the canvas.
    anchor: (f64, f64),
    scroll_accumulator: f64,
    /// Segmentation tools: image point where the drag started and the last one.
    image_start: (f64, f64),
    image_last: (f64, f64),
}

/// Row spacing / column spacing of an instance (1 when unknown).
fn pixel_aspect(meta: &InstanceMeta) -> f64 {
    meta.plane
        .map(|p| p.row_spacing / p.col_spacing)
        .filter(|a| a.is_finite() && *a > 0.0)
        .unwrap_or(1.0)
}

/// (quarter turns, horizontal flip, vertical flip) of a camera.
type Orientation = (u8, bool, bool);

/// After the user zoomed or panned (the camera is theirs, not the state's),
/// the orientation the camera must take, `None` to keep it: the state's on
/// an image it references, the plain one on an image it does not if the
/// state oriented the camera (`pr_framed`); never over an orientation the
/// user chose.
fn orientation_after_user_camera(
    pr: Option<&ImagePresentation>,
    pr_framed: bool,
    user_orientation: bool,
    current: Orientation,
) -> Option<Orientation> {
    if user_orientation {
        return None;
    }
    let target = match pr {
        Some(p) => {
            let (k, flip) = camera_rotation(p.spatial);
            (k, flip, false)
        }
        None if pr_framed => (0, false, false),
        None => return None,
    };
    (target != current).then_some(target)
}

fn fitted_camera(meta: &InstanceMeta, size: (u32, u32)) -> Option<Camera2D> {
    let pixel = meta.pixel.as_ref()?;
    Some(Camera2D::fit(
        (u32::from(pixel.columns), u32::from(pixel.rows)),
        (f64::from(size.0), f64::from(size.1)),
        pixel_aspect(meta),
    ))
}

/// The window an image opens with: the user's preferred window for its modality (BF-28),
/// else the file's, else the frame's range. A presentation state's comes before it
/// (`voi_update`), the user's own choice before all.
pub(crate) fn opening_voi(
    file: Option<VoiWindow>,
    preferred: Option<VoiWindow>,
    frame: (f32, f32),
) -> VoiWindow {
    preferred
        .or(file)
        .unwrap_or_else(|| VoiWindow::from_min_max(f64::from(frame.0), f64::from(frame.1)))
}

fn initial_voi(
    meta: &InstanceMeta,
    frame: &DecodedFrame,
    preferred: Option<VoiWindow>,
) -> VoiWindow {
    opening_voi(meta.voi.first().copied(), preferred, (frame.min, frame.max))
}

/// The preferred opening window (BF-28) of a grey image of `store` (the modality of its
/// source series: an MPR plane takes its CT's); `None` for a colour image.
fn preferred_voi(store: &SeriesStore, meta: &InstanceMeta) -> Option<VoiWindow> {
    if meta.pixel.as_ref().is_some_and(|p| p.is_color()) {
        return None;
    }
    let stack = untrack(|| store.source_store().stack())?.ok()?;
    let modality = stack
        .instances
        .first()
        .and_then(|m| m.raw.str(dicom_dictionary_std::tags::MODALITY))?;
    crate::preferences::with_current(|r| r.window_for(Some(&modality)))
}

/// Pointer position relative to the target, in fractional CSS pixels
/// (web-sys exposes `offsetX`/`offsetY` as integers only).
pub(crate) fn pointer_offset(ev: &web_sys::MouseEvent) -> (f64, f64) {
    let read = |name: &str, fallback: i32| {
        js_sys::Reflect::get(ev, &name.into())
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(f64::from(fallback))
    };
    (
        read("offsetX", ev.offset_x()),
        read("offsetY", ev.offset_y()),
    )
}

pub(crate) fn device_pixel_ratio() -> f64 {
    window().device_pixel_ratio().max(1.0)
}

#[component]
pub fn Viewport(
    store: SeriesStore,
    index: usize,
    #[prop(optional)] tool: Option<Signal<Tool>>,
    /// Exposed so toolbars can act on the viewport.
    #[prop(optional)]
    state: Option<RwSignal<ViewState>>,
    /// Cine playback and its speed in frames per second.
    #[prop(optional)]
    playing: Option<Signal<bool>>,
    #[prop(optional)] fps: Option<Signal<u32>>,
    /// Cine played backwards: from the last slice to the first.
    #[prop(optional)]
    reverse: Option<Signal<bool>>,
    /// Show and expose draw metrics.
    #[prop(optional)]
    debug: bool,
    /// Brush size and threshold of the segmentation tools.
    #[prop(optional)]
    seg_tools: Option<SegToolSettings>,
    /// Annotations of the study.
    #[prop(optional)]
    annotations: Option<AnnotationStore>,
    /// Patient-space point shared by the MPR viewports.
    #[prop(optional)]
    crosshair: Option<RwSignal<Option<Crosshair>>>,
    /// Image of the active viewport, drawn here as a reference line.
    #[prop(optional)]
    reference: Option<Signal<Option<ReferenceSource>>>,
    /// Region of a report link, drawn when it is on the shown slice.
    #[prop(optional)]
    highlight: Option<Signal<Option<Highlight>>>,
    /// Presentation state applied to the cell (never on an MPR plane).
    #[prop(optional)]
    presentation: Option<Signal<Option<Arc<PresentationState>>>>,
    /// Names of the presentation state's graphic layers the user hid.
    #[prop(optional)]
    hidden_layers: Option<RwSignal<Vec<String>>>,
    /// The presentation states of the series, newest first: shows the badge
    /// and its list (not given on an MPR plane).
    #[prop(optional)]
    pr_available: Option<Signal<Vec<PresentationSummary>>>,
    /// The state applied to the cell, even while it loads.
    #[prop(optional)]
    pr_applied: Option<Signal<Option<String>>>,
    /// Why a state of the list could not be read.
    #[prop(optional)]
    pr_error: Option<Callback<String, Option<String>>>,
    /// A state of the list (or none) was chosen.
    #[prop(optional)]
    on_choose_pr: Option<Callback<Option<String>>>,
    /// The PET of the cell: fused over this series, or this PET alone.
    #[prop(optional)]
    pet: Option<RwSignal<Option<PetDisplay>>>,
    /// The volume of the fused PET.
    #[prop(optional)]
    pet_volume: Option<Signal<Option<PetVolumeState>>>,
    /// The store of the fused PET: its shown segmentations (a SEG made on the PET) are drawn
    /// over this series, each pixel taking the label of the PET voxel nearest it.
    #[prop(optional)]
    pet_store: Option<Signal<Option<SeriesStore>>>,
    /// The dose of the cell: overlaid on this series, or this dose alone.
    #[prop(optional)]
    dose: Option<RwSignal<Option<DoseDisplay>>>,
    /// Volume, reference and instances of that dose.
    #[prop(optional)]
    dose_overlay: Option<Signal<Option<DoseOverlay>>>,
    /// RT structure sets drawn on the series (its source series for an MPR plane).
    #[prop(optional)]
    structures: Option<Signal<Vec<StructureSet>>>,
    /// Display settings of the RT structures.
    #[prop(optional)]
    rt_settings: Option<Signal<RtSettings>>,
    /// Isocentres of the shown RT Plans of the series' frame of reference.
    #[prop(optional)]
    plan_marks: Option<Signal<Vec<crate::plans::PlanMark>>>,
    /// Multi-point annotation being drawn (Cobb, polygon, freehand,
    /// polyline): held by the page, whose keyboard handler arbitrates
    /// Backspace, Enter and Escape (`crate::trace::trace_key`).
    #[prop(optional)]
    trace: Option<RwSignal<Option<Trace>>>,
    /// The study's key images: a star top right on a marked image (none on
    /// an MPR plane, never an image of the PACS).
    #[prop(optional)]
    key_images: Option<KeyImageStore>,
    /// Shift + wheel moved the cell by one slice alone (BF-06): the page
    /// sets the new offset of its links and keeps the others where they are.
    #[prop(optional)]
    on_slice_alone: Option<Callback<()>>,
) -> impl IntoView {
    let trace = trace.unwrap_or_else(|| RwSignal::new(None));
    let pet = pet.unwrap_or_else(|| RwSignal::new(None));
    let pet_volume = pet_volume.unwrap_or_else(|| Signal::stored(None));
    let pet_store = pet_store.unwrap_or_else(|| Signal::stored(None));
    // The PET's grid (`vrt::mask::native_grid`) and the labels of its segmentations last drawn
    // here, by (layer, edit, plane): a window drag draws again without resampling them.
    let pet_grid = StoredValue::new(None::<(String, Option<NativeGrid>)>);
    let pet_labels = StoredValue::new(Vec::<(PetLabelsKey, Vec<u8>, Option<Vec<u8>>)>::new());
    let dose = dose.unwrap_or_else(|| RwSignal::new(None));
    let dose_overlay = dose_overlay.unwrap_or_else(|| Signal::stored(None));
    let hidden_layers_signal = hidden_layers.unwrap_or_else(|| RwSignal::new(Vec::new()));
    let hidden_layers: Signal<Vec<String>> = hidden_layers_signal.into();
    let presentation = presentation.unwrap_or_else(|| Signal::stored(None));
    let highlight = highlight.unwrap_or_else(|| Signal::stored(None));
    let crosshair = crosshair.unwrap_or_else(|| RwSignal::new(None));
    let annotations = annotations.unwrap_or_default();
    let stats = StoredValue::new(DrawStats::default());
    // Time of the latest user input not yet reflected on screen.
    let input_at = StoredValue::new(None::<f64>);
    // (mean draw, max latency, mean latency), in milliseconds.
    let metrics = RwSignal::new((0.0f64, 0.0f64, 0.0f64));
    let playing = playing.unwrap_or_else(|| Signal::stored(false));
    let fps = fps.unwrap_or_else(|| Signal::stored(20));
    let tool = tool.unwrap_or_else(|| Signal::stored(Tool::WindowLevel));
    let state = state.unwrap_or_else(|| RwSignal::new(ViewState::default()));
    let canvas_ref = NodeRef::<html::Canvas>::new();
    let size = RwSignal::new((0u32, 0u32));
    let rendered = RwSignal::new(false);
    // Labelled pixels in the drawn image (exposed for tests).
    let shown_labels = RwSignal::new(0usize);
    // Heatmaps of the drawn image (fractional segmentations whose segments
    // hold several values), for the value under the pointer.
    let heat_pixels = StoredValue::new(Vec::<HeatPixels>::new());
    let renderer: SendWrapper<Rc<RefCell<Option<GlRenderer>>>> =
        SendWrapper::new(Rc::new(RefCell::new(None)));
    let error = RwSignal::new(None::<String>);
    // The browser took the WebGL context back (iPadOS under memory pressure, a GPU reset):
    // nothing is drawn until it gives it back, then a new renderer uploads everything again.
    let gl_lost = RwSignal::new(false);

    let stack = {
        let store = store.clone();
        Memo::new(move |_| store.stack().and_then(Result::ok))
    };
    // The titles of the shown image's key image marks (by instance and frame,
    // `key_images::image_key`, whatever its slice).
    // On an MPR plane, the marks of images made of that plane (and slab).
    let key_titles = {
        let mpr = store.mpr().is_some();
        let base = store.source_store().series_uid().to_owned();
        Memo::new(move |_| -> Vec<KeyObjectTitle> {
            let Some(key_images) = key_images else {
                return Vec::new();
            };
            let (Some(slice), slab) = state.with(|s| (s.slice, s.slab)) else {
                return Vec::new();
            };
            if mpr {
                let plane = stack.with(|s| s.as_ref().and_then(|s| s.plane(slice)));
                return plane
                    .map(|plane| {
                        let view = crate::key_images::DerivedView::Plane {
                            plane,
                            plane_name: String::new(),
                            slab,
                            centre: plane.position,
                        };
                        key_images.on_plane(&base, &view)
                    })
                    .unwrap_or_default();
            }
            stack
                .with(|s| s.as_ref().and_then(|s| image_key(s, slice)))
                .map(|(sop, frame)| key_images.on_image(&sop, frame))
                .unwrap_or_default()
        })
    };
    // The displayed image for the RT sections: series, slice, plane, size
    // (not the frame, so that frames arriving recompute nothing).
    let section_key = {
        let store = store.clone();
        Memo::new(move |_| -> Option<SectionKey> {
            // A turned plane previewed (BF-04): no RT section, isodose nor plan mark on it.
            if store.mpr_previewing() {
                return None;
            }
            let stack = stack.get()?;
            let slice = state.with(|s| s.slice)?;
            let meta = stack.meta(slice);
            let pixel = meta.pixel.as_ref()?;
            Some(SectionKey {
                series_uid: store.series_uid().to_owned(),
                slice,
                plane: stack.plane(slice)?,
                size: (u32::from(pixel.columns), u32::from(pixel.rows)),
            })
        })
    };

    // The shown series is a PET (shown alone), or a PET fused over it: what
    // its metadata says, its window and how to set it (shared with the
    // « TEP » tab).
    let PetControls {
        own_pet,
        fusion,
        facts: pet_facts,
        window: pet_window_signal,
        ..
    } = PetControls::new(stack.into(), pet, pet_volume, state);
    // Whether the fused PET covers the shown image (`None`: no fusion drawn).
    let pet_on_slice = RwSignal::new(None::<bool>);
    // Colour table of a PET shown alone.
    let alone_colormap = move || {
        pet.with(|d| {
            d.as_ref()
                .filter(|d| d.mode == PetMode::Alone)
                .map_or(Colormap::GreyInverted, |d| d.colormap)
        })
    };

    // The shown dose (alone or overlaid), its reference and wash window
    // (shared with the « Dose » tab).
    let DoseControls {
        own_dose,
        now: dose_now,
        fusion: dose_fusion,
        reference: dose_reference_signal,
        window_gy: dose_window_gy_signal,
        window: dose_window_signal,
        ..
    } = DoseControls::new(stack.into(), dose, dose_overlay, state);
    // Whether the overlaid dose covers the shown image (`None`: not overlaid).
    let dose_on_slice = RwSignal::new(None::<bool>);
    let dose_colormap = move || dose.with(|d| d.as_ref().map_or(Colormap::Rainbow, |d| d.colormap));

    // Start in the middle of the stack once it is known.
    Effect::new(move |_| {
        if let Some(stack) = stack.get()
            && state.with_untracked(|s| s.slice.is_none() || s.len != stack.len())
            && !stack.is_empty()
        {
            state.update(|s| {
                s.len = stack.len();
                s.slice = Some(s.slice.unwrap_or(stack.len() / 2).min(stack.len() - 1));
            });
        }
    });

    // A lost WebGL context (`render::context`): the renderer's objects are gone with it; once
    // restored, the next draw makes a new one.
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
                    gl_lost.try_set(true);
                },
                move || {
                    gl_lost.try_set(false);
                },
            );
            context_watch.set_value(Some(SendWrapper::new(watch)));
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
    on_cleanup(move || {
        observer.try_with_value(|o| {
            if let Some(o) = o {
                o.0.disconnect();
            }
        });
    });

    // Fit the image whenever the view size, the slice or the orientation
    // changes, unless the user zoomed or panned. Only those are tracked: this
    // effect writes `camera`.
    let slice = Memo::new(move |_| state.with(|s| s.slice));
    // The slab the cell shows (BF-04): the one of the menu when at least two frames of the
    // stack fall in it (a thinner one is the image itself).
    let chosen_slab = Memo::new(move |_| state.with(|s| s.slab));
    let effective_slab = {
        let store = store.clone();
        Memo::new(move |_| -> Option<Slab> {
            let slab = chosen_slab.get()?;
            let slice = slice.get()?;
            stack.track();
            (store.slab_frames(slice, slab).len() >= 2).then_some(slab)
        })
    };
    // Its frames are requested first, and a combination it no longer needs stops.
    {
        let store = store.clone();
        Effect::new(move |_| {
            let shown = effective_slab.get().zip(slice.get()).map(|(s, i)| (i, s));
            store.set_slab(index, shown);
        });
    }
    {
        let store = store.clone();
        on_cleanup(move || store.set_slab(index, None));
    }
    // What the last draw showed of the slab (corner, `data-slab-partial`).
    let slab_shown = RwSignal::new(None::<SlabShown>);
    // An oblique MPR image is being computed (`data-mpr-pending`), and the generation of the
    // MPR image drawn last (`data-mpr-generation`, BF-04).
    let mpr_pending = RwSignal::new(false);
    let drawn_generation = RwSignal::new(None::<u64>);
    // A projected PET finished in steps: draw again.
    let fused_done = RwSignal::new(0u64);
    // An oblique image or a slab being computed: the moving logo of the corner.
    crate::activity::watch(crate::activity::Activity::Computing, move || {
        mpr_pending.get() || slab_shown.with(|s| s.is_some_and(|s| !s.projected))
    });
    let orientation =
        Memo::new(move |_| state.with(|s| s.camera.map(|c| (c.quarter_turns, c.flip_h, c.flip_v))));
    // The applied presentation state as it applies to the shown image;
    // `None` on an image it does not reference.
    let image_pr = Memo::new(move |_| -> Option<Arc<ImagePresentation>> {
        let pr = presentation.get()?;
        let stack = stack.get()?;
        let frame = *stack.frames.get(slice.get()?)?;
        let meta = stack.instances.get(frame.instance)?;
        let pixel = meta.pixel.as_ref()?;
        pr.for_image(
            &meta.sop_instance_uid,
            frame.frame,
            (u32::from(pixel.columns), u32::from(pixel.rows)),
        )
        .map(Arc::new)
    });
    // Slices the applied state references (ticks of the scrollbar): once
    // per state and stack, not on every resize.
    let pr_slices = Memo::new(move |_| {
        let pr = presentation.get()?;
        let stack = stack.get()?;
        Some(referenced_slices(&stack, &pr))
    });
    // Whether the camera was last oriented by a presentation state: an image
    // it does not reference gets the usual fit, without its rotation.
    let pr_framed = StoredValue::new(false);
    // Generation of the MPR stack the camera was last fitted to (BF-04): a turned plane has
    // images of another size and pixel shape, fitted again (the user's zoom goes with them).
    let mpr_generation = {
        let store = store.clone();
        Memo::new(move |_| store.mpr_generation())
    };
    let fitted_generation = StoredValue::new(0u64);
    // The image the camera was last set for: a turned plane's camera is carried from it.
    let framed_plane = StoredValue::new(None::<ImagePlane>);
    let store_for_camera = store.clone();
    Effect::new(move |_| {
        let size = size.get();
        orientation.track();
        let pr = image_pr.get();
        let generation = mpr_generation.get();
        let regenerated = fitted_generation.get_value() != generation;
        let (Some(stack), Some(slice)) = (stack.get(), slice.get()) else {
            return;
        };
        if size.0 == 0 {
            return;
        }
        fitted_generation.set_value(generation);
        let previous_plane = framed_plane.get_value();
        framed_plane.set_value(stack.plane(slice));
        let (current, user_camera, user_orientation) =
            state.with_untracked(|s| (s.camera, s.user_camera, s.user_orientation));
        // A turned MPR plane keeps the framing (millimetres per pixel, the crosshair in
        // place, BF-04), but for the planes of origin of a camera the user did not touch.
        if regenerated
            && !(store_for_camera.mpr_at_identity() && !user_camera)
            && let Some(carried) = crate::components::crosshair_layer::carried_after_turn(
                current,
                previous_plane.as_ref(),
                &stack,
                slice,
                crosshair.with_untracked(|c| c.as_ref().map(|c| c.point)),
                size,
            )
        {
            if current != Some(carried) {
                state.update(|s| s.camera = Some(carried));
            }
            return;
        }
        if user_camera && !regenerated {
            // The user's zoom and pan stay; only the orientation follows
            // the shown image (CODEBASE §7.3, decisions 2026-11-03).
            if let Some(c) = current
                && let Some((k, h, v)) = orientation_after_user_camera(
                    pr.as_deref(),
                    pr_framed.get_value(),
                    user_orientation,
                    (c.quarter_turns, c.flip_h, c.flip_v),
                )
            {
                state.update(|s| {
                    if let Some(c) = &mut s.camera {
                        (c.quarter_turns, c.flip_h, c.flip_v) = (k, h, v);
                    }
                });
            }
            pr_framed.set_value(pr.is_some());
            return;
        }
        let meta = stack.meta(slice);
        let fitted = match (pr, current, meta.pixel.as_ref()) {
            (Some(p), _, Some(pixel)) => Some(pr_camera(
                &p,
                (u32::from(pixel.columns), u32::from(pixel.rows)),
                pixel_aspect(meta),
                (f64::from(size.0), f64::from(size.1)),
                device_pixel_ratio(),
                current
                    .filter(|_| user_orientation)
                    .map(|c| (c.quarter_turns, c.flip_h, c.flip_v)),
            )),
            (None, Some(_), _) if pr_framed.get_value() && !user_orientation => {
                fitted_camera(meta, size)
            }
            // The image's own pixel shape: a turned MPR plane has square pixels.
            (None, Some(current), Some(pixel)) => Some(
                Camera2D {
                    pixel_aspect: pixel_aspect(meta),
                    ..current
                }
                .refit(
                    (u32::from(pixel.columns), u32::from(pixel.rows)),
                    (f64::from(size.0), f64::from(size.1)),
                ),
            ),
            _ => fitted_camera(meta, size),
        };
        pr_framed.set_value(image_pr.with_untracked(Option::is_some));
        if fitted.is_some() && current != fitted {
            state.update(|s| s.camera = fitted);
        }
    });

    // The window follows the presentation state of the shown image, unless
    // the user chose one. Only that, the user's choice and a missing window
    // (after a reset) are tracked: this effect writes `voi`.
    let voi_inputs = Memo::new(move |_| state.with(|s| (s.user_voi, s.voi.is_none())));
    // Whether a presentation state set the window of this viewport: until
    // then the window is left as the viewport chose it.
    let pr_windowed = StoredValue::new(false);
    // The state's window could not be brought onto the image's values.
    let window_unmapped = RwSignal::new(false);
    {
        let store = store.clone();
        Effect::new(move |_| {
            voi_inputs.track();
            let p = image_pr.get();
            if p.is_none() && !pr_windowed.get_value() {
                return;
            }
            pr_windowed.set_value(true);
            let (Some(stack), Some(slice)) = (stack.get_untracked(), slice.get_untracked()) else {
                return;
            };
            let meta = stack.meta(slice);
            // Unknown while the frame is not decoded if the metadata has
            // none: the window is then cleared, and the draw sets the
            // image's own once the frame is there.
            let preferred = preferred_voi(&store, meta);
            let initial = preferred.or_else(|| meta.voi.first().copied()).or_else(|| {
                store
                    .frame(slice)
                    .map(|frame| initial_voi(meta, &frame, None))
            });
            let pr_lut =
                presentation.with_untracked(|pr| pr.as_ref().and_then(|pr| pr.modality_lut));
            let unmapped = window_not_rescaled(p.as_deref(), pr_lut, meta.modality_lut);
            if window_unmapped.get_untracked() != unmapped {
                window_unmapped.set(unmapped);
            }
            let (user_voi, current) = state.with_untracked(|s| (s.user_voi, s.voi));
            if let Some(voi) = voi_update(
                p.as_deref(),
                user_voi,
                current,
                initial,
                pr_lut,
                meta.modality_lut,
            ) {
                state.update(|s| s.voi = voi);
            }
        });
    }

    // Cine: advance one slice per tick while playing.
    let cine = StoredValue::new(None::<IntervalHandle>);
    Effect::new(move |_| {
        if let Some(handle) = cine.get_value() {
            handle.clear();
        }
        let handle = playing.get().then(|| {
            let period = std::time::Duration::from_millis(u64::from(1000 / fps.get().clamp(1, 60)));
            set_interval_with_handle(
                move || {
                    // Read at each tick: turning it over keeps the rhythm.
                    let backwards = reverse.and_then(|r| r.try_get_untracked()).unwrap_or(false);
                    state.try_update(if backwards {
                        ViewState::retreat_wrapping
                    } else {
                        ViewState::advance_wrapping
                    });
                },
                period,
            )
            .ok()
        });
        cine.set_value(handle.flatten());
    });
    on_cleanup(move || {
        if let Some(Some(handle)) = cine.try_get_value() {
            handle.clear();
        }
    });

    // Draws the current state. Runs in a requestAnimationFrame callback, so
    // it reads everything untracked.
    // Shutters and overlays belong to the whole state, not to an image of
    // it (`PresentationState::shutter`, `overlays`): masks are kept by
    // (state, frame size), the last few, recomputed otherwise.
    type ShutterKey = (String, u32, u32);
    let shutters = StoredValue::new(Vec::<(ShutterKey, Option<Arc<Vec<u8>>>)>::new());
    // The same for the overlays (labels, colour table), by (state, frame
    // size, hidden layers).
    type OverlayKey = (String, u32, u32, Vec<String>);
    type OverlayImage = Option<Arc<(Vec<u8>, Vec<u8>)>>;
    let overlay_cache = StoredValue::new(Vec::<(OverlayKey, OverlayImage)>::new());
    let palettes = StoredValue::new(None::<(String, Arc<Vec<u8>>)>);
    // Resampled PET grids, by (PET series, shown series, geometry and size of
    // the image — `PlaneKey`: an MPR plane turned keeps its indices —,
    // `FrameKey::variant` of the image: a slab's PET is projected through it).
    type FusedKey = (String, String, PlaneKey, u64);
    let fused_cache = StoredValue::new(Vec::<(FusedKey, Option<Arc<FusedSlice>>)>::new());
    // The projected PET being computed in steps, if any: a step finding
    // another key here stops.
    let fused_job = StoredValue::new(None::<FusedKey>);
    let remember_fused = move |key: FusedKey, grid: Option<Arc<FusedSlice>>| {
        fused_cache.try_update_value(|list| {
            if list.len() >= FUSED_CACHE {
                list.remove(0);
            }
            list.push((key, grid));
        });
    };
    let alone_colormap_untracked = move || {
        pet.with_untracked(|d| {
            d.as_ref()
                .filter(|d| d.mode == PetMode::Alone)
                .map_or(Colormap::GreyInverted, |d| d.colormap)
        })
    };
    // Images and their overlays interpolated between pixels, else drawn as squares
    // (« Pixels nets », a preference of the user).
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
            if let Some(gl) = renderer.borrow_mut().as_mut() {
                gl.set_smooth(smooth.try_get_untracked().unwrap_or(true));
            }
            let (w, h) = size.get_untracked();
            let Some(st) = state.try_get_untracked() else {
                return;
            };
            let (Some(stack), Some(slice), Some(canvas)) =
                (stack.get_untracked(), st.slice, canvas_ref.get_untracked())
            else {
                return;
            };
            store.set_current(slice);
            // A turned plane previewed while a handle is dragged (BF-04): its image alone.
            let point = crosshair.with_untracked(|c| c.as_ref().map(|c| c.point));
            if let Some(drawn) = crate::components::crosshair_layer::draw_preview(
                &store,
                &renderer,
                &canvas,
                &stack,
                slice,
                &st,
                point,
                (w, h),
            ) {
                match drawn {
                    Ok(()) => rendered.set(true),
                    Err(e) => error.set(Some(e)),
                }
                return;
            }
            // On a slab, its projection once every frame is in and combined,
            // the central frame until then (BF-04).
            let slab = effective_slab.get_untracked();
            let (frame, shown_slab) = match slab {
                None => (store.frame(slice), None),
                Some(slab) => {
                    let wanted = store.slab_frames(slice, slab).len();
                    match store.slab_frame(slice, slab) {
                        SlabFrame::Ready(f) => (
                            Some(f),
                            Some(SlabShown {
                                slab,
                                ready: wanted,
                                wanted,
                                projected: true,
                            }),
                        ),
                        SlabFrame::Partial {
                            central,
                            ready,
                            wanted,
                        } => (
                            Some(central),
                            Some(SlabShown {
                                slab,
                                ready,
                                wanted,
                                projected: false,
                            }),
                        ),
                        SlabFrame::Pending => (
                            None,
                            Some(SlabShown {
                                slab,
                                ready: 0,
                                wanted,
                                projected: false,
                            }),
                        ),
                    }
                }
            };
            if slab_shown.get_untracked() != shown_slab {
                slab_shown.set(shown_slab);
            }
            let projected = shown_slab.filter(|s| s.projected).map(|s| s.slab);
            let generation = store.mpr_generation_untracked();
            let variant = FrameKey::variant(generation, projected);
            let Some(frame) = frame else {
                // An oblique MPR image being computed: the image shown stays (BF-04).
                if store.frame_pending(slice) {
                    if !mpr_pending.get_untracked() {
                        mpr_pending.set(true);
                    }
                    return;
                }
                rendered.set(false);
                error.set(
                    store
                        .failure(slice)
                        .map(|e| trf("Image illisible : {e}", &[("e", e)])),
                );
                return;
            };
            if w == 0 {
                return;
            }
            let meta = stack.meta(slice);
            let plane_key = stack
                .plane(slice)
                .map(|p| PlaneKey::new(&p, (frame.width, frame.height)));
            let (Some(camera), Some(voi)) = (st.camera, st.voi) else {
                // A PET alone starts at 0–5 SUV when the SUV is known.
                let pet_voi = own_pet.with_untracked(|f| {
                    f.as_ref()
                        .and_then(|f| alone_initial_voi(&f.scale, f.suv.is_ok()))
                });
                // A dose alone starts at 10–110 % of its reference when known.
                let dose_voi = own_dose
                    .get_untracked()
                    .then(|| dose_now.get_untracked())
                    .flatten()
                    .and_then(|(d, o)| {
                        let (_, r) = o.ready()?;
                        let (lo, hi) = wash_window_gy(&d, r.gy);
                        Some(VoiWindow {
                            center: (lo + hi) / 2.0,
                            width: hi - lo,
                            function: VoiFunction::LinearExact,
                        })
                    });
                state.update(|s| {
                    s.camera = s.camera.or_else(|| fitted_camera(meta, (w, h)));
                    s.voi =
                        s.voi.or(pet_voi).or(dose_voi).or_else(|| {
                            Some(initial_voi(meta, &frame, preferred_voi(&store, meta)))
                        });
                });
                return;
            };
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
            gl.set_smooth(smooth.try_get_untracked().unwrap_or(true));
            let monochrome1 = meta
                .pixel
                .as_ref()
                .is_some_and(|p| p.photometric == Photometric::Monochrome1);
            // Under a presentation state, only its LUT shape inverts.
            let image_pr = image_pr.get_untracked();
            let inverted =
                display_inverted(image_pr.as_ref().map(|p| p.shape), monochrome1, st.invert);
            let shutter = image_pr.as_ref().and_then(|p| {
                let sop = presentation
                    .with_untracked(|pr| pr.as_ref().map(|pr| pr.sop_instance_uid.clone()))?;
                let key = (sop, frame.width, frame.height);
                let cached = shutters.with_value(|list| {
                    list.iter().find(|(k, _)| *k == key).map(|(_, m)| m.clone())
                });
                let mask = cached.unwrap_or_else(|| {
                    let mask = shutter_mask(
                        &p.shutter,
                        p.shutter_overlay.as_slice(),
                        frame.width,
                        frame.height,
                    )
                    .map(Arc::new);
                    shutters.update_value(|list| {
                        if list.len() >= SHUTTER_CACHE {
                            list.remove(0);
                        }
                        list.push((key, mask.clone()));
                    });
                    mask
                })?;
                let [r, g, b] = shutter_rgb(p.shutter.color);
                let mut lut = vec![0u8; 256 * 4];
                lut[4..8].copy_from_slice(&[r, g, b, 255]);
                Some((mask, lut))
            });
            // Overlays of the state on layers the user did not hide.
            let overlay = image_pr.as_ref().and_then(|p| {
                let sop = presentation
                    .with_untracked(|pr| pr.as_ref().map(|pr| pr.sop_instance_uid.clone()))?;
                let hidden = hidden_layers.get_untracked();
                let key = (sop, frame.width, frame.height, hidden);
                let cached = overlay_cache.with_value(|list| {
                    list.iter().find(|(k, _)| *k == key).map(|(_, m)| m.clone())
                });
                cached.unwrap_or_else(|| {
                    let overlays: Vec<_> = p
                        .overlays
                        .iter()
                        .filter(|(l, _)| !key.3.contains(&l.name))
                        .cloned()
                        .collect();
                    let image = overlay_labels(&overlays, frame.width, frame.height).map(Arc::new);
                    overlay_cache.update_value(|list| {
                        if list.len() >= SHUTTER_CACHE {
                            list.remove(0);
                        }
                        list.push((key, image.clone()));
                    });
                    image
                })
            });
            // Pseudo-colour palette of the state, built once per state.
            let palette = image_pr.as_ref().and_then(|p| {
                let palette = p.palette.as_ref()?;
                let sop = presentation
                    .with_untracked(|pr| pr.as_ref().map(|pr| pr.sop_instance_uid.clone()))?;
                let cached = palettes.with_value(|c| c.clone().filter(|(k, _)| *k == sop));
                let (_, rgba) = cached.unwrap_or_else(|| {
                    let entry = (sop, Arc::new(palette.to_rgba(4096)));
                    palettes.set_value(Some(entry.clone()));
                    entry
                });
                Some(rgba)
            });
            // A PET alone is coloured by its table (a state's palette wins).
            let pet_palette = (palette.is_none() && own_pet.with_untracked(Option::is_some))
                .then(|| alone_colormap_untracked().lut_rgba())
                .or_else(|| {
                    // A dose alone is coloured by its table too.
                    (palette.is_none() && own_dose.get_untracked()).then(|| {
                        dose.with_untracked(|d| {
                            d.as_ref().map_or(Colormap::Rainbow, |d| d.colormap)
                        })
                        .lut_rgba()
                    })
                });
            // The fused PET resampled in the plane of the shown image, projected
            // through its slab (decision 4 of BF-04: MIP → SUV max); a large
            // projection is computed in steps, the PET left out meanwhile.
            let fused = fusion.get_untracked().and_then(|(d, volume)| {
                let volume = volume.ready()?.clone();
                let plane = stack.plane(slice)?;
                let size = (frame.width, frame.height);
                let key: FusedKey = (
                    d.pet_series.clone(),
                    store.series_uid().to_owned(),
                    PlaneKey::new(&plane, size),
                    variant,
                );
                let cached = fused_cache.with_value(|list| {
                    list.iter().find(|(k, _)| *k == key).map(|(_, f)| f.clone())
                });
                if let Some(grid) = cached {
                    return Some((d, volume, Some(grid)));
                }
                let Some(slab) = projected else {
                    let grid = fused_slice(&volume.volume, &plane, size).map(Arc::new);
                    remember_fused(key, grid.clone());
                    return Some((d, volume, Some(grid)));
                };
                let grid = match fused_slab_grid(&volume.volume, &plane, size, slab) {
                    None => None,
                    Some(SlabFusion::Thin(thin)) => Some(Arc::new(thin)),
                    Some(SlabFusion::Grid(grid)) if grid.samples() <= FUSED_BLOCK_SAMPLES => {
                        let mut values = vec![0.0; grid.width as usize * grid.height as usize];
                        grid.fill_rows(&volume.volume, 0..grid.height, &mut values);
                        Some(Arc::new(grid.into_slice(values)))
                    }
                    Some(SlabFusion::Grid(grid)) => {
                        if fused_job.get_value().as_ref() != Some(&key) {
                            fused_job.set_value(Some(key.clone()));
                            let pet = volume.clone();
                            leptos::task::spawn_local(async move {
                                let width = grid.width as usize;
                                let step = (FUSED_STEP_SAMPLES / grid.samples_per_row().max(1))
                                    .max(1) as u32;
                                let mut values = vec![0.0; width * grid.height as usize];
                                let mut start = 0;
                                while start < grid.height {
                                    let end = (start + step).min(grid.height);
                                    let rows =
                                        &mut values[start as usize * width..end as usize * width];
                                    grid.fill_rows(&pet.volume, start..end, rows);
                                    start = end;
                                    crate::pages::viewer::yield_now().await;
                                    let current = fused_job.try_get_value().flatten();
                                    if current.as_ref() != Some(&key) {
                                        return;
                                    }
                                }
                                remember_fused(key, Some(Arc::new(grid.into_slice(values))));
                                fused_job.try_set_value(None);
                                fused_done.try_update(|n| *n += 1);
                            });
                        }
                        return Some((d, volume, None));
                    }
                };
                remember_fused(key, grid.clone());
                Some((d, volume, Some(grid)))
            });
            // A projection being computed: no PET drawn yet, its coverage
            // left as it was.
            let computing = matches!(fused, Some((_, _, None)));
            let fused = fused.and_then(|(d, volume, grid)| Some((d, volume, grid?)));
            let on_slice = fused.as_ref().map(|(_, _, grid)| grid.is_some());
            if !computing && pet_on_slice.get_untracked() != on_slice {
                pet_on_slice.set(on_slice);
            }
            let fusion_lut = fused.as_ref().map(|(d, _, _)| d.colormap.lut_rgba());
            let fusion_layer = match (&fused, &fusion_lut) {
                (Some((d, volume, Some(grid))), Some(lut)) if d.visible => {
                    let (lower, upper) = fusion_window(d, volume);
                    Some(FusionLayer {
                        key: format!(
                            "{}:{}:{}:{variant}",
                            d.pet_series,
                            store.series_uid(),
                            plane_key.unwrap_or(PlaneKey(0))
                        ),
                        slice: grid,
                        image: (frame.width, frame.height),
                        lut,
                        lower: lower as f32,
                        upper: upper as f32,
                        opacity: d.opacity as f32,
                        band: None,
                    })
                }
                _ => None,
            };
            // The overlaid dose resampled in the plane of the shown image.
            let dosed = dose_fusion.get_untracked().and_then(|(d, overlay)| {
                let (volume, reference) = overlay.ready()?;
                let plane = stack.plane(slice)?;
                // On a slab, the dose of the central plane (decision 4 of
                // BF-04: a projected dose is no dose distribution).
                let key: FusedKey = (
                    format!("dose:{}", d.instance),
                    store.series_uid().to_owned(),
                    PlaneKey::new(&plane, (frame.width, frame.height)),
                    0,
                );
                let cached = fused_cache.with_value(|list| {
                    list.iter().find(|(k, _)| *k == key).map(|(_, f)| f.clone())
                });
                let grid = cached.unwrap_or_else(|| {
                    let grid = fused_slice(&volume.volume, &plane, (frame.width, frame.height))
                        .map(Arc::new);
                    remember_fused(key, grid.clone());
                    grid
                });
                Some((d, reference, grid))
            });
            let dose_covers = dosed.as_ref().map(|(_, _, grid)| grid.is_some());
            if dose_on_slice.get_untracked() != dose_covers {
                dose_on_slice.set(dose_covers);
            }
            let dose_lut = dosed.as_ref().map(|(d, _, _)| d.colormap.lut_rgba());
            let dose_layer = match (&dosed, &dose_lut) {
                (Some((d, reference, Some(grid))), Some(lut))
                    if d.visible && d.style == DoseStyle::Wash =>
                {
                    let (lower, upper) = wash_window_gy(d, reference.gy);
                    Some(FusionLayer {
                        key: format!(
                            "dose:{}:{}:{}",
                            d.instance,
                            store.series_uid(),
                            plane_key.unwrap_or(PlaneKey(0))
                        ),
                        slice: grid,
                        image: (frame.width, frame.height),
                        lut,
                        lower: lower as f32,
                        upper: upper as f32,
                        opacity: d.opacity as f32,
                        band: wash_band_gy(d, reference.gy).map(|b| b as f32),
                    })
                }
                _ => None,
            };
            let fusions: Vec<FusionLayer> = fusion_layer.into_iter().chain(dose_layer).collect();
            gl.resize(w, h);
            let key = FrameKey::with_variant(store.series_uid(), slice, variant);
            let view = (f64::from(w), f64::from(h));
            let start = now_ms();
            // Segmentations drawn over the image, bottom to top.
            struct ShownLayer {
                seg: SegmentationState,
                labels: Vec<u8>,
                lut: Vec<u8>,
                fractions: Option<Vec<u8>>,
                display: FractionDisplay,
                heat_lut: Option<Vec<u8>>,
            }
            let pixels = frame.width as usize * frame.height as usize;
            let mut layers: Vec<ShownLayer> = store
                .shown_segmentations()
                .into_iter()
                .filter(SegmentationState::has_content)
                .filter_map(|seg| {
                    let labels = store.labels(&seg, slice).filter(|l| l.len() == pixels)?;
                    let lut = color_lut(&seg.segments().get_untracked());
                    let fractions = store.fractions(&seg, slice).filter(|f| f.len() == pixels);
                    let display = seg.fraction_display().get_untracked();
                    let heat_lut = fractions
                        .as_ref()
                        .and(display.colormap)
                        .map(Colormap::lut_rgba);
                    Some(ShownLayer {
                        seg,
                        labels,
                        lut,
                        fractions,
                        display,
                        heat_lut,
                    })
                })
                .collect();
            // The segmentations of the fused PET, above those of the series: each pixel the
            // label of the PET voxel nearest it, on the plane of the image shown.
            if let Some(pet_store) = pet_store.get_untracked()
                && pet_store.series_uid() != store.source_store().series_uid()
                && let Some(target) = stack.plane(slice)
            {
                let grid = pet_grid_of(pet_grid, &pet_store);
                if let Some(grid) = grid {
                    let size = (frame.width, frame.height);
                    let plane = PlaneKey::new(&target, size);
                    for seg in pet_store
                        .shown_segmentations()
                        .into_iter()
                        .filter(SegmentationState::has_content)
                    {
                        let key = PetLabelsKey {
                            series: pet_store.series_uid().to_owned(),
                            layer: seg.id(),
                            edit: seg.version_untracked(),
                            plane,
                        };
                        let cached = pet_labels.with_value(|cache| {
                            cache
                                .iter()
                                .find(|(k, ..)| *k == key)
                                .map(|(_, l, f)| (l.clone(), f.clone()))
                        });
                        let (labels, fractions) = cached.unwrap_or_else(|| {
                            let labels = seg.with_labelmap(|map| {
                                labels_on_plane(map, &grid, &target, size.0, size.1)
                            });
                            let fractions = seg.with_fractions(|map| {
                                map.map(|map| labels_on_plane(map, &grid, &target, size.0, size.1))
                            });
                            pet_labels.update_value(|cache| {
                                cache.retain(|(k, ..)| k.series == key.series);
                                if cache.len() >= PET_LABELS_KEPT {
                                    cache.remove(0);
                                }
                                cache.push((key.clone(), labels.clone(), fractions.clone()));
                            });
                            (labels, fractions)
                        });
                        if labels.len() != pixels {
                            continue;
                        }
                        let lut = color_lut(&seg.segments().get_untracked());
                        let display = seg.fraction_display().get_untracked();
                        let heat_lut = fractions
                            .as_ref()
                            .and(display.colormap)
                            .map(Colormap::lut_rgba);
                        layers.push(ShownLayer {
                            seg,
                            labels,
                            lut,
                            fractions,
                            display,
                            heat_lut,
                        });
                    }
                }
            }
            // Pixels drawn: those of visible segments, within the window of
            // a fractional segmentation.
            let labelled = layers
                .iter()
                .map(|l| {
                    let visible = |i: usize, v: u8| {
                        l.lut[usize::from(v) * 4 + 3] != 0
                            && l.fractions.as_ref().is_none_or(|f| l.display.shows(f[i]))
                    };
                    l.labels
                        .iter()
                        .enumerate()
                        .filter(|&(i, &v)| v != 0 && visible(i, v))
                        .count()
                })
                .sum();
            if shown_labels.get_untracked() != labelled {
                shown_labels.set(labelled);
            }
            // The heatmaps of this image, for their value under the pointer.
            heat_pixels.set_value(
                layers
                    .iter()
                    .filter(|l| l.seg.heatmap().get_untracked())
                    .filter_map(|l| {
                        Some(HeatPixels {
                            width: frame.width,
                            labels: l.labels.clone(),
                            fractions: l.fractions.clone()?,
                            lut: l.lut.clone(),
                            segments: l.seg.segments().get_untracked(),
                        })
                    })
                    .collect(),
            );
            let mut layers: Vec<LabelLayer> = layers
                .iter()
                .map(|l| LabelLayer {
                    labels: &l.labels,
                    lut: &l.lut,
                    opacity: l.seg.opacity().get_untracked(),
                    outline: l.seg.outline().get_untracked(),
                    fractions: l.fractions.as_deref(),
                    fraction_window: (l.display.lower, l.display.upper),
                    heat_lut: l.heat_lut.as_deref(),
                })
                .collect();
            // The overlays of the state cover the image and the segmentations.
            if let Some(image) = &overlay
                && image.0.len() == frame.width as usize * frame.height as usize
            {
                layers.push(LabelLayer {
                    labels: &image.0,
                    lut: &image.1,
                    opacity: 1.0,
                    outline: false,
                    fractions: None,
                    fraction_window: (0.0, 1.0),
                    heat_lut: None,
                });
            }
            // The shutter covers all of them.
            if let Some((mask, lut)) = &shutter
                && mask.len() == frame.width as usize * frame.height as usize
            {
                layers.push(LabelLayer {
                    labels: mask,
                    lut,
                    opacity: 1.0,
                    outline: false,
                    fractions: None,
                    fraction_window: (0.0, 1.0),
                    heat_lut: None,
                });
            }
            match gl.draw(
                &key,
                &frame,
                &camera,
                view,
                &voi,
                &st.color,
                inverted,
                &layers,
                palette
                    .as_deref()
                    .map(Vec::as_slice)
                    .or(pet_palette.as_deref()),
                &fusions,
            ) {
                Ok(()) => {
                    rendered.set(true);
                    if mpr_pending.get_untracked() {
                        mpr_pending.set(false);
                    }
                    if store.mpr().is_some() && drawn_generation.get_untracked() != Some(generation)
                    {
                        drawn_generation.set(Some(generation));
                    }
                    if error.with_untracked(Option::is_some) {
                        error.set(None);
                    }
                }
                Err(e) => error.set(Some(e)),
            }
            if debug {
                let input = input_at.get_value();
                input_at.set_value(None);
                stats.update_value(|s| s.record(start, now_ms(), input));
                metrics.set(
                    stats.with_value(|s| {
                        (s.mean_draw_ms(), s.max_latency_ms(), s.mean_latency_ms())
                    }),
                );
            }
        }))
    };

    // Whenever the state, the size or the available frames change, mark the
    // viewport dirty: at most one draw per display frame.
    let frame_requested = StoredValue::new(false);
    {
        let store = store.clone();
        Effect::new(move |_| {
            store.version();
            size.track();
            state.track();
            stack.track();
            canvas_ref.track();
            image_pr.track();
            hidden_layers.track();
            fusion.track();
            own_pet.track();
            pet.track();
            dose_fusion.track();
            own_dose.track();
            dose.track();
            effective_slab.track();
            fused_done.track();
            gl_lost.track();
            let pet_segs = pet_store
                .get()
                .map(|s| s.shown_segmentations())
                .unwrap_or_default();
            for seg in store.shown_segmentations().into_iter().chain(pet_segs) {
                seg.version();
                seg.voxels().track();
                seg.segments().track();
                seg.opacity().track();
                seg.outline().track();
                seg.fraction_display().track();
            }
            smooth.track();
            if frame_requested.get_value() {
                return;
            }
            frame_requested.set_value(true);
            let draw_now = draw_now.clone();
            request_animation_frame(move || {
                // `None` once the viewport is gone.
                if frame_requested
                    .try_update_value(|requested| *requested = false)
                    .is_some()
                {
                    draw_now();
                }
            });
        });
    }

    let set_slice = move |delta: i64| state.update(|s| s.step(delta));

    let drag = StoredValue::new(None::<Drag>);
    // Brush outline under the pointer and scissors rectangle, in CSS pixels.
    let cursor = RwSignal::new(None::<(f64, f64)>);
    let scissors = RwSignal::new(None::<((f64, f64), (f64, f64))>);
    // Freehand contour being drawn: CSS points (preview) and image points,
    // and whether it erases.
    let contour = RwSignal::new(None::<Vec<(f64, f64)>>);
    let contour_image = StoredValue::new(Vec::<(f64, f64)>::new());
    let contour_erase = StoredValue::new(false);
    let seg_tools = seg_tools.unwrap_or_default();

    // Image point (continuous pixel coordinates) under a CSS position of the canvas.
    let to_image = move |offset: (f64, f64)| -> (f64, f64) {
        let dpr = device_pixel_ratio();
        let view = size.get_untracked();
        state
            .with_untracked(|s| s.camera)
            .map(|c| {
                c.screen_to_image(
                    (offset.0 * dpr, offset.1 * dpr),
                    (f64::from(view.0), f64::from(view.1)),
                )
            })
            .unwrap_or((-1.0, -1.0))
    };
    // Brush radii in pixels (columns, rows) for the current slice.
    let brush_radii = move || -> (f64, f64) {
        let radius = seg_tools.radius_mm.get_untracked().max(0.1);
        let spacing = stack
            .get_untracked()
            .zip(state.with_untracked(|s| s.slice))
            .and_then(|(stack, slice)| stack.plane(slice))
            .map_or((1.0, 1.0), |p| (p.col_spacing, p.row_spacing));
        (radius / spacing.0, radius / spacing.1)
    };
    // One step of a segmentation stroke from `from` to `to` (image points).
    let segment_apply = {
        let store = store.clone();
        move |tool: Tool, from: (f64, f64), to: (f64, f64), finish: bool| {
            // In an MPR plane, the source series' segmentation is edited.
            let (Some(seg), Some(slice)) = (
                store.source_store().segmentation(),
                state.with_untracked(|s| s.slice),
            ) else {
                return;
            };
            let active = seg.active().get_untracked();
            if !seg.can_edit() {
                return;
            }
            let locked = seg.locked();
            let frame = store.frame(slice);
            let (min, max) = seg_tools.threshold.get_untracked();
            let ctx = PaintContext {
                active,
                locked: &locked,
                threshold: (tool == Tool::ThresholdBrush).then_some(ThresholdRange { min, max }),
                values: frame.as_ref().map(|f| f.values.as_slice()),
            };
            let radii = brush_radii();
            let paint = |map: &mut Labelmap, slice: usize| match tool {
                Tool::Brush | Tool::ThresholdBrush => {
                    paint_segment(map, slice, from, to, radii, PaintMode::Paint, &ctx)
                }
                Tool::Eraser => paint_segment(map, slice, from, to, radii, PaintMode::Erase, &ctx),
                Tool::Scissors if finish => fill_rect(map, slice, from, to, PaintMode::Paint, &ctx),
                Tool::Contour if finish => {
                    let mode = if contour_erase.get_value() {
                        PaintMode::Erase
                    } else {
                        PaintMode::Paint
                    };
                    contour_image
                        .with_value(|polygon| fill_polygon(map, slice, polygon, mode, &ctx))
                }
                Tool::Fill if to.0 >= 0.0 && to.1 >= 0.0 => {
                    flood_fill(map, slice, (to.0 as usize, to.1 as usize), &ctx)
                }
                _ => 0,
            };
            match store.plane_labelmap(&seg, slice) {
                // MPR: paint a copy of the plane, then write it back voxel by voxel.
                Some(mut plane) => {
                    if paint(&mut plane, 0) > 0 {
                        seg.edit_voxels(|map| store.write_plane(map, slice, plane.slice(0)));
                    }
                }
                None => seg.edit(|map| paint(map, slice)),
            }
        }
    };
    let segment_down = {
        let store = store.clone();
        let segment_apply = segment_apply.clone();
        move |tool: Tool, point: (f64, f64)| {
            if let (Some(seg), Some(slice)) = (
                store.source_store().segmentation(),
                state.with_untracked(|s| s.slice),
            ) {
                if store.mpr().is_some() {
                    seg.begin_voxel_stroke();
                } else {
                    seg.begin_stroke(slice);
                }
            }
            if !matches!(tool, Tool::Scissors | Tool::Contour) {
                segment_apply(tool, point, point, false);
            }
        }
    };
    let segment_stroke = {
        let segment_apply = segment_apply.clone();
        move |tool: Tool, from: (f64, f64), to: (f64, f64)| segment_apply(tool, from, to, false)
    };
    let segment_up = {
        let store = store.clone();
        move |tool: Tool, start: (f64, f64), end: (f64, f64)| {
            if matches!(tool, Tool::Scissors | Tool::Contour) {
                segment_apply(tool, start, end, true);
            }
            if let Some(seg) = store.source_store().segmentation() {
                if store.mpr().is_some() {
                    seg.end_voxel_stroke();
                } else {
                    seg.end_stroke();
                }
            }
        }
    };
    // Annotation being drawn, handle being dragged, and the CSS point where
    // the current drag started.
    let draft = RwSignal::new(None::<Annotation>);
    let editing = StoredValue::new(None::<Edit>);
    // Reach of a press on a handle: wider for a finger than for a mouse.
    let handle_tolerance = StoredValue::new(HANDLE_TOLERANCE_PX);
    let annotation_start = StoredValue::new((0.0f64, 0.0f64));
    // An unfinished annotation or trace belongs to its tool and slice: drop
    // it when either changes (not when the view zooms or pans).
    let shown_slice = Memo::new(move |_| state.with(|s| s.slice));
    Effect::new(move |_| {
        tool.track();
        shown_slice.track();
        if draft.with_untracked(Option::is_some) {
            draft.set(None);
        }
        if trace.with_untracked(Option::is_some) {
            trace.set(None);
        }
        editing.set_value(None);
    });
    let layer_view = {
        let store = store.clone();
        Signal::derive(move || -> Option<LayerView> {
            store.version();
            let stack = stack.get()?;
            let st = state.get();
            let slice = st.slice?;
            let meta = stack.meta(slice);
            let (w, h) = size.get();
            Some(LayerView {
                series_uid: store.series_uid().to_owned(),
                slice,
                base_series_uid: store.source_store().series_uid().to_owned(),
                half_step: crate::reports::half_step(&stack, slice),
                camera: st.camera?,
                size: (f64::from(w), f64::from(h)),
                dpr: device_pixel_ratio(),
                plane: stack.plane(slice),
                frame: store.frame(slice),
                unit: if meta
                    .raw
                    .str(dicom_dictionary_std::tags::MODALITY)
                    .as_deref()
                    == Some("CT")
                {
                    "HU"
                } else {
                    ""
                },
                central_plane: effective_slab.get().is_some(),
            })
            .map(|view| {
                let point = crosshair.with_untracked(|c| c.as_ref().map(|c| c.point));
                crate::components::crosshair_layer::with_preview(view, &store, point)
            })
        })
    };
    let crosshair_grip = crate::components::crosshair_layer::CrosshairGrip::new(
        store.clone(),
        layer_view,
        crosshair,
    );
    // Patient-space point under a CSS position, with the annotation template
    // (series, instance, frame, slice) of the shown slice.
    let annotation_at = {
        let store = store.clone();
        move |offset: (f64, f64), kind: AnnotationKind| -> Option<Annotation> {
            let stack = stack.get_untracked()?;
            let slice = state.with_untracked(|s| s.slice)?;
            let meta = stack.meta(slice);
            let plane = stack.plane(slice);
            let w = image_to_world(plane.as_ref(), to_image(offset));
            // On a reconstructed plane: that plane of its base series, so
            // that it is recorded in patient space and shows on coplanar
            // images.
            let mpr_plane = store.mpr().zip(plane.as_ref()).map(|((mpr, _, _), plane)| {
                crate::reports::mpr_plane_ref(
                    store.source_store().series_uid(),
                    &format!("{mpr:?}"),
                    plane,
                )
            });
            // Its study (BF-06): that of the series, the base series' for an MPR plane.
            let study_uid =
                Some(store.source_store().study_uid().to_owned()).filter(|s| !s.is_empty());
            Some(Annotation {
                id: 0,
                kind,
                series_uid: store.series_uid().to_owned(),
                sop_uid: meta.sop_instance_uid.clone(),
                frame: stack.frames[slice].frame,
                slice,
                points: vec![w],
                label: String::new(),
                mpr_plane,
                study_uid,
                ..Default::default()
            })
        }
    };
    // Press on a handle of an annotation of this slice (or on the outline of
    // a freehand region, which moves whole): edit it.
    let grab_annotation = move |offset: (f64, f64)| -> bool {
        let Some(view) = layer_view.get_untracked() else {
            return false;
        };
        let shown = annotations.list.with_untracked(|l| {
            crate::annotations::shown_in_view(
                l,
                &view.series_uid,
                view.slice,
                &view.base_series_uid,
                view.plane.as_ref(),
                view.half_step,
            )
        });
        let tolerance = handle_tolerance.get_value();
        for a in shown {
            let screen: Vec<(f64, f64)> = a.points.iter().map(|&w| view.to_css(w)).collect();
            let edit = if a.kind.has_vertex_handles() {
                hit_handle(&screen, offset, tolerance).map(|i| Edit::Vertex(a.id, i))
            } else {
                hit_outline(&screen, offset, tolerance, true).then(|| Edit::Whole {
                    id: a.id,
                    last: view.css_to_world(offset),
                })
            };
            if let Some(edit) = edit {
                editing.set_value(Some(edit));
                annotations.selected.set(Some(a.id));
                return true;
            }
        }
        false
    };
    // An input of a traced tool (`crate::trace`) at a CSS position; the
    // annotation it finished is added.
    let trace_input = {
        let annotation_at = annotation_at.clone();
        move |kind: AnnotationKind, input: Input, offset: (f64, f64)| {
            let (Some(view), Some(mut template)) =
                (layer_view.get_untracked(), annotation_at(offset, kind))
            else {
                return;
            };
            template.points.clear();
            let to_world = |p: (f64, f64)| view.css_to_world(p);
            let to_css = |w: Vec3| view.to_css(w);
            let place = Place {
                template: &template,
                plane: view.plane,
                to_world: &to_world,
                to_css: &to_css,
                tolerance: handle_tolerance.get_value(),
            };
            let mut done = None;
            trace.update(|t| done = trace::feed(t, input, &place));
            if let Some(a) = done {
                annotations.add(a);
            }
        }
    };
    let annotation_down = {
        let annotation_at = annotation_at.clone();
        let trace_input = trace_input.clone();
        move |tool: Tool, offset: (f64, f64)| -> bool {
            let Some(kind) = tool.annotation_kind() else {
                return false;
            };
            // A traced tool: while it traces every press is its own,
            // otherwise a press on a handle edits.
            if trace::is_traced(kind) {
                let tracing =
                    trace.with_untracked(|t| t.as_ref().is_some_and(|t| t.kind() == kind));
                if tracing || !grab_annotation(offset) {
                    trace_input(kind, Input::Press(offset), offset);
                }
                return true;
            }
            let Some(mut base) = annotation_at(offset, kind) else {
                return false;
            };
            let point = base.points[0];
            // Third click of an angle.
            if let Some(mut d) = draft
                .get_untracked()
                .filter(|d| d.kind == AnnotationKind::Angle && d.points.len() == 3)
            {
                d.points[2] = point;
                draft.set(None);
                annotations.add(d);
                return false;
            }
            if grab_annotation(offset) {
                return true;
            }
            if kind == AnnotationKind::Probe {
                annotations.add(base);
                return false;
            }
            base.points.push(point);
            draft.set(Some(base));
            annotation_start.set_value(offset);
            true
        }
    };
    let annotation_move = {
        let annotation_at = annotation_at.clone();
        move |offset: (f64, f64), dragging: bool| {
            let Some(point) = annotation_at(offset, AnnotationKind::Probe).map(|a| a.points[0])
            else {
                return;
            };
            if dragging && let Some(edit) = editing.get_value() {
                match edit {
                    Edit::Vertex(id, i) => annotations.set_point(id, i, point),
                    Edit::Whole { id, last } => {
                        annotations.translate(id, point - last);
                        editing.set_value(Some(Edit::Whole { id, last: point }));
                    }
                }
                return;
            }
            draft.update(|d| {
                if let Some(d) = d {
                    // While dragging the first arm (or a two-point shape) move point 1,
                    // afterwards the angle's free third point.
                    let i = if dragging { 1 } else { 2 };
                    if let Some(p) = d.points.get_mut(i) {
                        *p = point;
                    }
                }
            });
        }
    };
    let annotation_up = move |offset: (f64, f64)| {
        if editing.get_value().is_some() {
            editing.set_value(None);
            return;
        }
        let Some(mut d) = draft.get_untracked() else {
            return;
        };
        let start = annotation_start.get_value();
        let plane = stack
            .get_untracked()
            .and_then(|s| s.plane(d.slice.min(s.len().saturating_sub(1))));
        let moved = ((offset.0 - start.0).powi(2) + (offset.1 - start.1).powi(2)).sqrt();
        if moved < MIN_DRAG_PX || is_degenerate(&d, plane.as_ref()) {
            draft.set(None);
            return;
        }
        match d.kind {
            AnnotationKind::Angle if d.points.len() == 2 => {
                d.points.push(d.points[1]);
                draft.set(Some(d));
            }
            AnnotationKind::Arrow => {
                d.label = window()
                    .prompt_with_message(tr("Texte de la flèche"))
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                draft.set(None);
                annotations.add(d);
            }
            _ => {
                draft.set(None);
                annotations.add(d);
            }
        }
    };

    let move_crosshair = {
        let annotation_at = annotation_at.clone();
        let store = store.clone();
        move |offset: (f64, f64)| {
            if let Some(a) = annotation_at(offset, AnnotationKind::Probe) {
                crosshair.set(Some(Crosshair::on(&store, a.points[0])));
            }
        }
    };
    let crosshair_on_move = move_crosshair.clone();
    // PET value under the pointer: the nearest voxel of a fused PET, or the
    // pixel of a PET shown alone, in the unit shown.
    let pet_value = RwSignal::new(None::<String>);
    // Pointer position over the canvas (CSS pixels), while it is over it.
    let hover = RwSignal::new(None::<(f64, f64)>);
    // A tool is pressed (mouse button down or finger driving the tool).
    let pressed = RwSignal::new(false);
    // Sections of the RT structures on the shown image, and the structure
    // whose contour is under the pointer: with a navigation tool and nothing
    // pressed, its contour thickens and its name follows the pointer.
    let rt_sections = structures.map(|sets| RtSections::new(sets, section_key.into()));
    let rt_hovered = Memo::new(move |_| -> Option<RtHover> {
        let sections = rt_sections?;
        let at = hover.get()?;
        if pressed.get() || !tool.get().is_navigation() {
            return None;
        }
        let view = layer_view.get()?;
        sections.drawn.with(|drawn| hover_at(drawn, &view, at))
    });
    // A click (or a tap) on a contour with a navigation tool selects its
    // structure; elsewhere, the selection stays.
    let select_structure = move |offset: (f64, f64), anchor: (f64, f64)| {
        let Some(sections) = rt_sections else {
            return;
        };
        let dpr = device_pixel_ratio();
        let moved = (offset.0 - anchor.0 / dpr).hypot(offset.1 - anchor.1 / dpr);
        if moved > CLICK_SLOP_PX {
            return;
        }
        let Some(view) = layer_view.get_untracked() else {
            return;
        };
        untrack(|| {
            sections.drawn.with(|drawn| {
                if let Some(hit) = hover_at(drawn, &view, offset)
                    && let Some((set, _)) = drawn.iter().find(|(set, _)| set.sop_uid == hit.set)
                {
                    set.selected.set(Some(hit.roi));
                }
            })
        });
    };
    // The image drawn at `slice`: a slab's projection once it is ready, with its mode, else
    // the frame itself (the central one of a slab whose frames are still missing).
    let shown_frame = {
        let store = store.clone();
        move |slice: usize| -> Option<(Arc<DecodedFrame>, Option<SlabMode>)> {
            match effective_slab.get_untracked() {
                None => Some((store.frame(slice)?, None)),
                Some(slab) => match store.slab_frame(slice, slab) {
                    SlabFrame::Ready(f) => Some((f, Some(slab.mode))),
                    SlabFrame::Partial { central, .. } => Some((central, None)),
                    SlabFrame::Pending => None,
                },
            }
        }
    };
    let pet_value_at = {
        let store = store.clone();
        let shown_frame = shown_frame.clone();
        move |offset: (f64, f64)| -> Option<String> {
            let stack = stack.get_untracked()?;
            let slice = state.with_untracked(|s| s.slice)?;
            let point = to_image(offset);
            let (value, scale, mode) = match fusion.get_untracked() {
                Some((d, volume)) => {
                    let volume = volume.ready()?.clone();
                    // On a projected slab, the PET drawn: its projection there.
                    let projected =
                        slab_shown
                            .get_untracked()
                            .filter(|s| s.projected)
                            .and_then(|shown| {
                                let frame = store.frame(slice)?;
                                let key: FusedKey = (
                                    d.pet_series.clone(),
                                    store.series_uid().to_owned(),
                                    PlaneKey::new(
                                        &stack.plane(slice)?,
                                        (frame.width, frame.height),
                                    ),
                                    FrameKey::variant(
                                        store.mpr_generation_untracked(),
                                        Some(shown.slab),
                                    ),
                                );
                                let grid = fused_cache.with_value(|list| {
                                    list.iter().find(|(k, _)| *k == key).map(|(_, g)| g.clone())
                                })??;
                                Some((fusion_sample(&grid, point)?, shown.slab.mode))
                            });
                    match projected {
                        Some((v, mode)) => (f64::from(v), volume.scale.clone(), Some(mode)),
                        None => {
                            let world = image_to_world(stack.plane(slice).as_ref(), point);
                            (
                                f64::from(value_at(&volume.volume, world)?),
                                volume.scale.clone(),
                                None,
                            )
                        }
                    }
                }
                None => {
                    let scale = own_pet.with_untracked(|f| f.as_ref().map(|f| f.scale.clone()))?;
                    let (frame, mode) = shown_frame(slice)?;
                    if point.0 < 0.0 || point.1 < 0.0 {
                        return None;
                    }
                    let (c, r) = (point.0 as u32, point.1 as u32);
                    if c >= frame.width || r >= frame.height || frame.values.is_empty() {
                        return None;
                    }
                    (
                        f64::from(frame.values[(r * frame.width + c) as usize]),
                        scale,
                        mode,
                    )
                }
            };
            let suffix = mode
                .map(|m| format!(" ({})", slab_mode_word(m)))
                .unwrap_or_default();
            Some(format!(
                "{} : {:.2} {}{suffix}",
                tr("TEP"),
                scale.to_display(value),
                scale.unit.label()
            ))
        }
    };
    // Dose under the pointer: the nearest voxel of an overlaid dose, or the
    // pixel of a dose shown alone, with its share of the reference.
    let dose_value = RwSignal::new(None::<String>);
    let dose_value_at = {
        let store = store.clone();
        move |offset: (f64, f64)| -> Option<String> {
            let stack = stack.get_untracked()?;
            let slice = state.with_untracked(|s| s.slice)?;
            let (d, overlay) = dose_now.get_untracked()?;
            let point = to_image(offset);
            // The value in Gy, or mGy when chosen (a percentage follows it).
            let (factor, unit) = match overlay.state.ready() {
                Some(v) => {
                    let u = d.shown_unit(Some(&v.info.units));
                    (u.dose_factor(), u.dose_label(&v.info.units))
                }
                None => (1.0, "Gy".into()),
            };
            let value = if own_dose.get_untracked() {
                let frame = store.frame(slice)?;
                if point.0 < 0.0 || point.1 < 0.0 {
                    return None;
                }
                let (c, r) = (point.0 as u32, point.1 as u32);
                if c >= frame.width || r >= frame.height || frame.values.is_empty() {
                    return None;
                }
                f64::from(frame.values[(r * frame.width + c) as usize])
            } else if d.mode == DoseMode::Fusion {
                let volume = overlay.state.ready()?.clone();
                let world = image_to_world(stack.plane(slice).as_ref(), point);
                f64::from(value_at(&volume.volume, world)?)
            } else {
                return None;
            };
            if d.error {
                let share = overlay
                    .reference
                    .as_ref()
                    .filter(|r| r.gy > 0.0)
                    .map(|r| format!(" · {} %", format_signed_percent(value * 100.0 / r.gy)))
                    .unwrap_or_default();
                return Some(format!(
                    "{} : {} {unit}{share}",
                    tr("Écart"),
                    format_signed(value * factor)
                ));
            }
            let share = overlay
                .reference
                .as_ref()
                .filter(|r| r.gy > 0.0)
                .map(|r| format!(" · {} %", format_percent_1(value * 100.0 / r.gy)))
                .unwrap_or_default();
            Some(format!(
                "{} : {:.2} {unit}{share}",
                tr("Dose"),
                value * factor
            ))
        }
    };
    // Heatmap values under the pointer: the fraction of each heatmap of the
    // drawn image there, one line per heatmap.
    let heat_value = RwSignal::new(None::<String>);
    let heat_value_at = move |offset: (f64, f64)| -> Option<String> {
        let (x, y) = to_image(offset);
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let (c, r) = (x as u32, y as u32);
        let lines: Vec<String> =
            heat_pixels.with_value(|list| list.iter().filter_map(|h| h.value_at(c, r)).collect());
        (!lines.is_empty()).then(|| lines.join("\n"))
    };
    // Press of `tool` at a CSS position of the canvas (`position`: in the
    // coordinates of the later moves, client ones for a mouse).
    let begin = move |tool: Tool, offset: (f64, f64), position: (f64, f64), shift: bool| {
        let dpr = device_pixel_ratio();
        let image_point = to_image(offset);
        if tool == Tool::Scissors {
            scissors.set(Some((offset, offset)));
        }
        if tool == Tool::Contour {
            contour.set(Some(vec![offset]));
            contour_image.set_value(vec![image_point]);
            contour_erase.set_value(shift);
        }
        pressed.set(true);
        drag.set_value(Some(Drag {
            tool,
            last: position,
            anchor: (offset.0 * dpr, offset.1 * dpr),
            scroll_accumulator: 0.0,
            image_start: image_point,
            image_last: image_point,
        }));
        if tool.is_segmentation() {
            segment_down(tool, image_point);
        }
        if tool.is_annotation() && !annotation_down(tool, offset) {
            drag.set_value(None);
        }
        if tool == Tool::Crosshair && !crosshair_grip.press(offset, handle_tolerance.get_value()) {
            move_crosshair(offset);
        }
    };
    let hover_annotation = annotation_move.clone();
    let trace_drag = trace_input.clone();
    let trace_finish = trace_input.clone();
    let trace_touch = trace_input.clone();
    let trace_close = trace_input.clone();
    let trace_hover = trace_input.clone();
    // The shown image is a colour one (RGB, YBR, palette).
    let shows_colour = move || {
        let slice = state.with_untracked(|s| s.slice);
        stack.with_untracked(|stack| {
            stack.as_ref().zip(slice).is_some_and(|(stack, slice)| {
                slice < stack.len()
                    && stack
                        .meta(slice)
                        .pixel
                        .as_ref()
                        .is_some_and(|p| p.is_color())
            })
        })
    };
    // Drag of the pressed tool to a CSS position (`position` as for `begin`).
    let drag_to = move |offset: (f64, f64), position: (f64, f64), shift: bool| {
        let Some(mut d) = drag.get_value() else {
            return;
        };
        let delta = (position.0 - d.last.0, position.1 - d.last.1);
        d.last = position;
        let dpr = device_pixel_ratio();
        let view = size.get_untracked();
        let view = (f64::from(view.0), f64::from(view.1));
        match d.tool {
            // Shift: the window of the dose wash first, else of the fused PET.
            Tool::WindowLevel
                if shift
                    && dose_fusion.with_untracked(|f| {
                        f.as_ref().is_some_and(|(d, _)| d.style == DoseStyle::Wash)
                    }) =>
            {
                dose.update(|d| {
                    if let Some(d) = d {
                        d.window_pct = Some(wash_window_after_drag(d, delta));
                    }
                });
            }
            Tool::WindowLevel if shift && fusion.with_untracked(Option::is_some) => {
                if let Some((d, volume)) = fusion.get_untracked()
                    && let Some(volume) = volume.ready()
                {
                    let window = window_after_drag(fusion_window(&d, volume), delta);
                    pet.update(|p| {
                        if let Some(p) = p {
                            p.window = Some(window);
                        }
                    });
                }
            }
            // A colour image: brightness and contrast; Shift does nothing.
            Tool::WindowLevel if shows_colour() => {
                if !shift {
                    state.update(|s| {
                        s.color = s.color.after_drag(delta);
                        s.user_color = true;
                    });
                }
            }
            Tool::WindowLevel => state.update(|s| {
                s.voi = s.voi.map(|v| drag_window(&v, delta));
                s.user_voi = true;
            }),
            Tool::Pan => state.update(|s| {
                if let Some(c) = s.camera.as_mut() {
                    c.pan((delta.0 * dpr, delta.1 * dpr));
                    s.user_camera = true;
                }
            }),
            Tool::Zoom => state.update(|s| {
                if let Some(c) = s.camera.as_mut() {
                    // Down zooms in, as in OHIF (Cornerstone).
                    c.zoom_at(d.anchor, (delta.1 / 200.0).exp(), view);
                    s.user_camera = true;
                }
            }),
            Tool::StackScroll => {
                d.scroll_accumulator += delta.1;
                let steps = (d.scroll_accumulator / SCROLL_DRAG_PX).trunc();
                if steps != 0.0 {
                    d.scroll_accumulator -= steps * SCROLL_DRAG_PX;
                    set_slice(steps as i64);
                }
            }
            Tool::Scissors => {
                scissors.update(|r| {
                    if let Some(r) = r {
                        r.1 = offset;
                    }
                });
                d.image_last = to_image(offset);
            }
            Tool::Brush | Tool::Eraser | Tool::ThresholdBrush => {
                let point = to_image(offset);
                segment_stroke(d.tool, d.image_last, point);
                d.image_last = point;
            }
            Tool::Fill => {}
            Tool::Contour => {
                let far_enough = contour.with_untracked(|c| {
                    c.as_ref().and_then(|c| c.last()).is_none_or(|last| {
                        (offset.0 - last.0).hypot(offset.1 - last.1) >= CONTOUR_STEP_PX
                    })
                });
                if far_enough {
                    contour.update(|c| {
                        if let Some(c) = c {
                            c.push(offset);
                        }
                    });
                    contour_image.update_value(|c| c.push(to_image(offset)));
                }
            }
            Tool::Crosshair => {
                if !crosshair_grip.drag(offset, shift) {
                    crosshair_on_move(offset);
                }
            }
            Tool::Length
            | Tool::Angle
            | Tool::EllipseRoi
            | Tool::RectangleRoi
            | Tool::Probe
            | Tool::Arrow => {
                annotation_move(offset, true);
            }
            Tool::Cobb | Tool::Polygon | Tool::Freehand | Tool::Polyline => {
                if editing.get_value().is_some() {
                    annotation_move(offset, true);
                } else if let Some(kind) = d.tool.annotation_kind() {
                    trace_drag(kind, Input::Drag(offset), offset);
                }
            }
        }
        drag.set_value(Some(d));
    };
    // Release of the pressed tool at a CSS position.
    let finish = move |offset: (f64, f64)| {
        if let Some(d) = drag.get_value() {
            if d.tool.is_segmentation() {
                segment_up(d.tool, d.image_start, d.image_last);
            }
            if d.tool.is_traced() && editing.get_value().is_none() {
                if let Some(kind) = d.tool.annotation_kind() {
                    trace_finish(kind, Input::Release(offset), offset);
                }
            } else if d.tool.is_annotation() {
                annotation_up(offset);
            }
            if d.tool.is_navigation() {
                select_structure(offset, d.anchor);
            }
            if d.tool == Tool::Crosshair {
                crosshair_grip.release();
            }
        }
        pressed.set(false);
        scissors.set(None);
        contour.set(None);
        drag.set_value(None);
    };
    // Fingers (`crate::touch`): one drives the tool once it moved, a tap
    // presses and releases it, two pinch and pan or scroll the slices, a
    // double tap with a navigation tool gives back the initial view.
    let touches = StoredValue::new(TouchTracker::new(TouchConfig::with_scroll(TOUCH_SCROLL_PX)));
    let on_gestures = {
        let begin = begin.clone();
        let drag_to = drag_to.clone();
        let finish = finish.clone();
        move |gestures: Vec<Gesture>| {
            let chosen = tool.get_untracked();
            // The free third point of an angle is placed where the finger
            // leaves the image (it follows the finger until then).
            let placing_vertex = chosen == Tool::Angle
                && draft.with_untracked(|d| d.as_ref().is_some_and(|d| d.points.len() == 3));
            // A traced tool (`trace::touch_inputs`): a tap places a vertex, a
            // double tap closes a polygon or a polyline, a press that a
            // second finger interrupts is taken back.
            let traced = chosen.annotation_kind().filter(|k| trace::is_traced(*k));
            let multi = touches.with_value(TouchTracker::multi);
            for gesture in gestures {
                if let Some(kind) = traced
                    && !matches!(gesture, Gesture::Transform { .. } | Gesture::Scroll(_))
                {
                    for input in trace::touch_inputs(kind, gesture, multi) {
                        match input {
                            Input::Press(at) => {
                                handle_tolerance.set_value(TOUCH_HANDLE_TOLERANCE_PX);
                                begin(chosen, at, at, false);
                            }
                            Input::Drag(at) => drag_to(at, at, false),
                            Input::Release(at) => finish(at),
                            Input::Cancel => {
                                if editing.get_value().is_some() {
                                    editing.set_value(None);
                                } else {
                                    trace_touch(kind, Input::Cancel, (0.0, 0.0));
                                }
                                drag.set_value(None);
                            }
                            Input::Close { .. } | Input::Hover(_) => {
                                handle_tolerance.set_value(TOUCH_HANDLE_TOLERANCE_PX);
                                trace_touch(kind, input, (0.0, 0.0));
                            }
                        }
                    }
                    continue;
                }
                match gesture {
                    Gesture::Start { at } => {
                        if !placing_vertex {
                            handle_tolerance.set_value(TOUCH_HANDLE_TOLERANCE_PX);
                            begin(chosen, at, at, false);
                        }
                    }
                    Gesture::Move { at } => drag_to(at, at, false),
                    Gesture::End { at } => {
                        if placing_vertex && drag.get_value().is_none() {
                            begin(chosen, at, at, false);
                        }
                        finish(at);
                    }
                    Gesture::Tap { at, double } => {
                        if double && chosen.is_navigation() {
                            crosshair_grip.reset_cell(state, pet, dose);
                        } else {
                            handle_tolerance.set_value(TOUCH_HANDLE_TOLERANCE_PX);
                            begin(chosen, at, at, false);
                            finish(at);
                        }
                    }
                    Gesture::Transform {
                        center,
                        factor,
                        pan,
                    } => {
                        let dpr = device_pixel_ratio();
                        let view = size.get_untracked();
                        let view = (f64::from(view.0), f64::from(view.1));
                        state.update(|s| {
                            if let Some(c) = s.camera.as_mut() {
                                c.zoom_at((center.0 * dpr, center.1 * dpr), factor, view);
                                c.pan((pan.0 * dpr, pan.1 * dpr));
                                s.user_camera = true;
                            }
                        });
                    }
                    // Fingers moving up go on through the stack, as a page scrolls.
                    Gesture::Scroll(n) => set_slice(-n),
                }
            }
        }
    };
    let on_pointer_down = {
        let on_gestures = on_gestures.clone();
        move |ev: PointerEvent| {
            ev.prevent_default();
            let Some(canvas) = canvas_ref.get_untracked() else {
                return;
            };
            let _ = canvas.set_pointer_capture(ev.pointer_id());
            let offset = pointer_offset(&ev);
            if ev.pointer_type() == "touch" {
                if debug {
                    input_at.set_value(Some(now_ms()));
                }
                let mut out = Vec::new();
                touches.update_value(|t| out = t.down(ev.pointer_id(), offset, now_ms()));
                on_gestures(out);
                return;
            }
            let tool = match ev.button() {
                1 => Tool::Pan,
                2 => Tool::Zoom,
                _ => tool.get_untracked(),
            };
            handle_tolerance.set_value(HANDLE_TOLERANCE_PX);
            begin(
                tool,
                offset,
                (f64::from(ev.client_x()), f64::from(ev.client_y())),
                ev.shift_key(),
            );
        }
    };
    let on_pointer_move = {
        let on_gestures = on_gestures.clone();
        move |ev: PointerEvent| {
            if ev.pointer_type() == "touch" {
                let offset = pointer_offset(&ev);
                let mut out = Vec::new();
                touches.update_value(|t| out = t.moved(ev.pointer_id(), offset, now_ms()));
                on_gestures(out);
                return;
            }
            drag_to(
                pointer_offset(&ev),
                (f64::from(ev.client_x()), f64::from(ev.client_y())),
                ev.shift_key(),
            );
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
        if debug {
            input_at.set_value(Some(now_ms()));
        }
        // With Shift, Chromium turns the wheel into a horizontal scroll.
        let delta = if ev.shift_key() && ev.delta_y() == 0.0 {
            ev.delta_x()
        } else {
            ev.delta_y()
        };
        if delta == 0.0 {
            return;
        }
        if ev.ctrl_key() {
            let dpr = device_pixel_ratio();
            let view = size.get_untracked();
            let anchor = (pointer_offset(&ev).0 * dpr, pointer_offset(&ev).1 * dpr);
            let factor = if delta < 0.0 { 1.1 } else { 1.0 / 1.1 };
            state.update(|s| {
                if let Some(c) = s.camera.as_mut() {
                    c.zoom_at(anchor, factor, (f64::from(view.0), f64::from(view.1)));
                    s.user_camera = true;
                }
            });
        } else {
            set_slice(delta.signum() as i64);
            // Shift + wheel: this cell alone (its links take the new offset).
            if ev.shift_key()
                && let Some(alone) = on_slice_alone
            {
                alone.run(());
            }
        }
    };

    // Camera with the scale in CSS pixels, for text shown to the user.
    let css_camera = move || {
        state.with(|s| s.camera).map(|mut c| {
            c.scale /= device_pixel_ratio();
            c
        })
    };
    // The slab the corner and the attributes tell (BF-04): the one drawn last, while the
    // cell shows one.
    let shown_slab_text = move || {
        slab_shown
            .get()
            .filter(|s| s.wanted >= 2 && effective_slab.with(Option::is_some))
    };
    // Angle of a turned MPR plane with its plane of origin (« Oblique 30° »): it changes with
    // the stack.
    let oblique_deg = {
        let store = store.clone();
        Memo::new(move |_| {
            stack.track();
            store.oblique_deg()
        })
    };
    let previewing = {
        let store = store.clone();
        Memo::new(move |_| store.mpr_previewing())
    };
    let overlay = move || -> Option<OverlayText> {
        let stack = stack.get()?;
        let st = state.get();
        let slice = st.slice?;
        let colour = stack
            .meta(slice)
            .pixel
            .as_ref()
            .is_some_and(|p| p.is_color());
        let slab = shown_slab_text();
        let mut text = overlay_text(
            stack.meta(slice),
            stack.plane(slice),
            slice,
            stack.len(),
            &st.voi?,
            &css_camera()?,
            colour.then_some(&st.color),
            slab.map(|s| (s.slab, s.ready, s.wanted)),
            oblique_deg.get(),
        );
        // A turned plane previewed while a handle is dragged (BF-04).
        if previewing.get() {
            text.bottom_left.push("Aperçu".to_owned());
        }
        if let Some(s) = slab {
            // Every frame in, their projection not yet: the central frame shows.
            if !s.projected && s.ready >= s.wanted {
                text.bottom_left.push("Épaisseur en calcul".to_owned());
            }
            // The dose of the central plane (decision 4 of BF-04).
            if dose_fusion.with(|f| f.as_ref().is_some_and(|(d, _)| d.visible)) {
                text.bottom_left.push("Dose : plan central".to_owned());
            }
        }
        Some(text)
    };
    let labels = move || -> [String; 4] {
        let (Some(stack), Some(slice), Some(camera)) = (
            stack.get(),
            state.with(|s| s.slice),
            state.with(|s| s.camera),
        ) else {
            return Default::default();
        };
        orientation_labels(stack.plane(slice).as_ref(), &camera)
    };
    let scale = move || -> Option<(f64, String)> {
        let stack = stack.get()?;
        let slice = state.with(|s| s.slice)?;
        let plane = stack.plane(slice)?;
        let camera = css_camera()?;
        Some(scale_bar(plane.col_spacing / camera.scale, SCALE_BAR_PX))
    };

    // Value of the pixel under the pointer, above « Coupe » (bottom left):
    // Hounsfield units on a CT, the colour of a colour image (its value too
    // in a palette). Follows the slice and the frames received while the
    // pointer stays still. Not for a PET or a dose shown alone (their own
    // value line says it in their unit).
    let pixel_value = {
        let store = store.clone();
        let shown_frame = shown_frame.clone();
        move || -> Option<String> {
            let offset = hover.get()?;
            if own_pet.with(Option::is_some) || own_dose.get() {
                return None;
            }
            state.track();
            size.track();
            store.version();
            let stack = stack.get()?;
            let slice = state.with_untracked(|s| s.slice)?;
            effective_slab.track();
            let (frame, mode) = shown_frame(slice)?;
            let (x, y) = to_image(offset);
            if x < 0.0 || y < 0.0 {
                return None;
            }
            let (c, r) = (x as u32, y as u32);
            if c >= frame.width || r >= frame.height {
                return None;
            }
            let p = (r * frame.width + c) as usize;
            if let Some(rgba) = &frame.rgba {
                let rgb = rgba.get(p * 4..p * 4 + 3)?;
                let index = frame
                    .indices
                    .as_ref()
                    .and_then(|v| v.get(p))
                    .map(|&i| (tr("indice"), i));
                return Some(colour_probe_text([rgb[0], rgb[1], rgb[2]], index));
            }
            let value = *frame.values.get(p)?;
            let modality = stack
                .meta(slice)
                .raw
                .str(dicom_dictionary_std::tags::MODALITY)
                .unwrap_or_default();
            // On a projected slab, the value projected, suffixed with its mode.
            let text = match mode {
                Some(_) if value.is_nan() => return None,
                Some(mode) => slab_value_text(
                    value,
                    &modality,
                    mode == SlabMode::Mean,
                    slab_mode_word(mode),
                ),
                None => pixel_value_text(value, &modality),
            };
            Some(if modality.trim().eq_ignore_ascii_case("CT") {
                text
            } else {
                format!("{} : {text}", tr("Valeur"))
            })
        }
    };
    let corner = move |testid: &'static str,
                       class: &'static str,
                       pick: fn(OverlayText) -> Vec<String>| {
        view! {
            <div class=format!("overlay {class}") data-testid=testid>
                {move || {
                    overlay().map(pick).unwrap_or_default().into_iter().map(|line| view! { <div>{overlay_line(&line)}</div> }).collect_view()
                }}
            </div>
        }
    };
    let marker = move |testid: &'static str, class: &'static str, i: usize| {
        view! {
            <div class=format!("orientation {class}") data-testid=testid>
                {move || labels()[i].clone()}
            </div>
        }
    };

    let total = move || stack.get().map(|s| s.len().to_string()).unwrap_or_default();
    let series_number = move || {
        let stack = stack.get()?;
        let slice = state.with(|s| s.slice)?;
        stack
            .meta(slice)
            .raw
            .i32(dicom_dictionary_std::tags::SERIES_NUMBER)
            .map(|n| n.to_string())
    };
    let loaded = {
        let store = store.clone();
        move || {
            store.version();
            store.loaded_count().to_string()
        }
    };
    let store_uid = StoredValue::new(store.series_uid().to_owned());
    let pet_unit = move || pet_facts.with(|f| f.as_ref().map(|f| f.scale.unit.label()));
    let pet_window = move || pet_window_signal.get();
    let pet_colormap = move || -> Option<Colormap> {
        if own_pet.with(Option::is_some) {
            return Some(alone_colormap());
        }
        fusion.with(|f| f.as_ref().map(|(d, _)| d.colormap))
    };
    // Above the colour scale: loading, failure, nothing on this slice, hidden.
    let pet_status = Signal::derive(move || -> Option<String> {
        if own_pet.with(Option::is_some) {
            return None;
        }
        let (d, volume) = fusion.get()?;
        match volume {
            PetVolumeState::Loading { loaded, total } => Some(trf(
                "TEP : chargement {p} %",
                &[("p", (loaded * 100 / total.max(1)).to_string())],
            )),
            PetVolumeState::Failed(e) => Some(trf("TEP indisponible : {e}", &[("e", e)])),
            PetVolumeState::Ready(_) if pet_on_slice.get() == Some(false) => {
                Some(tr("TEP absente de cette coupe").to_owned())
            }
            PetVolumeState::Ready(_) if !d.visible => {
                Some(hinted("TEP masquée", KeyAction::Overlays))
            }
            PetVolumeState::Ready(_) => None,
        }
    });
    // The dose's reference (Gy) once known, and the unit shown.
    let dose_reference = move || dose_reference_signal.get();
    let dose_unit = move || -> Option<String> {
        let (d, o) = dose_now.get()?;
        Some(match o.state.ready() {
            Some(v) => unit_label(&d, &v.info),
            None if d.unit == DoseUnitChoice::Percent => "%".into(),
            None => d.unit.dose_label(&DoseUnits::Gy),
        })
    };
    let dose_window_gy = move || dose_window_gy_signal.get();
    let dose_window_shown = move || dose_window_signal.get();
    let dose_style = move || dose.with(|d| d.as_ref().map(|d| d.style));
    // Above the dose scale or legend: loading, failure, plan, slice, hidden.
    let dose_status = Signal::derive(move || -> Option<String> {
        let (d, o) = dose_now.get()?;
        match &o.state {
            DoseVolumeState::Loading { loaded, total } => Some(trf(
                "Dose : chargement {p} %",
                &[("p", (loaded * 100 / (*total).max(1)).to_string())],
            )),
            DoseVolumeState::Failed(e) => Some(trf("Dose indisponible : {e}", &[("e", e.clone())])),
            DoseVolumeState::Ready(_) if o.reference.is_none() => {
                Some(tr("Dose : lecture du plan…").to_owned())
            }
            DoseVolumeState::Ready(_) if dose_on_slice.get() == Some(false) => {
                Some(tr("Dose absente de cette coupe").to_owned())
            }
            DoseVolumeState::Ready(_) if !d.visible => {
                Some(hinted("Dose masquée", KeyAction::Overlays))
            }
            DoseVolumeState::Ready(_) => None,
        }
    });
    // Where the dose scale sits: under the PET's when both are shown.
    let dose_scale_class = Signal::derive(move || {
        let pet_shown = own_pet.with(Option::is_some) || fusion.with(Option::is_some);
        if pet_shown {
            "dose-scale lower".to_owned()
        } else {
            "dose-scale".to_owned()
        }
    });
    // Isodose lines: the dose ready, its visible levels.
    let isodose_source = Signal::derive(move || -> Option<IsodoseSource> {
        let (d, o) = dose_now.get()?;
        if d.style != DoseStyle::Lines || !d.visible {
            return None;
        }
        let (volume, reference) = o.ready()?;
        let levels = display_thresholds(&d, reference.gy);
        let labels = if d.labels {
            levels
                .iter()
                .map(|(percent, _)| line_label(&d, *percent, reference.gy, &volume.info.units))
                .collect()
        } else {
            Vec::new()
        };
        Some(IsodoseSource {
            instance: d.instance.clone(),
            volume,
            levels,
            error: d.error,
            labels,
        })
    });
    let legend_rows = Signal::derive(move || -> Vec<LegendRow> {
        let Some((d, o)) = dose_now.get() else {
            return Vec::new();
        };
        let Some((volume, reference)) = o.ready() else {
            return Vec::new();
        };
        display_thresholds(&d, reference.gy)
            .into_iter()
            .map(|(percent, _)| LegendRow {
                percent,
                color: line_color(&d, percent),
                label: display_level_label(&d, percent, reference.gy, &volume.info.units),
            })
            .collect()
    });
    let legend_reference = Signal::derive(move || -> Option<(String, String)> {
        let (d, o) = dose_now.get()?;
        let r = o.reference?;
        let units = o
            .state
            .ready()
            .map_or(DoseUnits::Gy, |v| v.info.units.clone());
        let unit = d.shown_unit(Some(&units));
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
    });

    // PET attributes for the tests, set on the node: an element takes at
    // most 26 attributes in the view macro.
    let viewport_ref = NodeRef::<html::Div>::new();
    // Whether the image is interpolated (`data-smooth`), for the tests.
    Effect::new(move |_| {
        if let Some(node) = viewport_ref.get() {
            let _ = node.set_attribute("data-smooth", &smooth.get().to_string());
        }
    });
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        let alone = own_pet.with(Option::is_some);
        let fused = fusion.get();
        let window = pet_window();
        let attributes = [
            (
                "data-pet",
                if alone {
                    store_uid.with_value(Clone::clone)
                } else {
                    fused
                        .as_ref()
                        .map(|(d, _)| d.pet_series.clone())
                        .unwrap_or_default()
                },
            ),
            (
                "data-pet-mode",
                match (alone, fused.is_some()) {
                    (true, _) => "alone",
                    (false, true) => "fusion",
                    _ => "",
                }
                .to_owned(),
            ),
            (
                "data-pet-ready",
                fused
                    .as_ref()
                    .is_some_and(|(_, v)| v.ready().is_some())
                    .to_string(),
            ),
            (
                "data-pet-on-slice",
                pet_on_slice
                    .get()
                    .map(|b| b.to_string())
                    .unwrap_or_default(),
            ),
            ("data-pet-unit", pet_unit().unwrap_or_default()),
            (
                "data-pet-lower",
                window.map(|w| scale_attr(w.0)).unwrap_or_default(),
            ),
            (
                "data-pet-upper",
                window.map(|w| scale_attr(w.1)).unwrap_or_default(),
            ),
            (
                "data-pet-colormap",
                pet_colormap()
                    .map(|c| c.key().to_owned())
                    .unwrap_or_default(),
            ),
            (
                "data-pet-opacity",
                fused
                    .as_ref()
                    .map(|(d, _)| format!("{:.2}", d.opacity))
                    .unwrap_or_default(),
            ),
            (
                "data-pet-visible",
                fused
                    .as_ref()
                    .map(|(d, _)| d.visible.to_string())
                    .unwrap_or_default(),
            ),
        ];
        for (name, value) in attributes {
            let _ = node.set_attribute(name, &value);
        }
    });
    // The study of the series (BF-06), once several are open (set on the
    // node: the element is at the macro's attribute limit); its source's
    // for an MPR plane.
    Effect::new({
        let store = store.clone();
        let studies = use_context::<crate::studies::OpenStudies>();
        move |_| {
            let Some(node) = viewport_ref.get() else {
                return;
            };
            if studies.is_some_and(|s| {
                s.badge_of_series(store.source_store().series_uid())
                    .is_some()
            }) {
                let _ = node.set_attribute("data-study-uid", store.study_uid());
            } else {
                let _ = node.remove_attribute("data-study-uid");
            }
        }
    });
    // Whether the WebGL context is lost (for the tests; on the node: attribute limit).
    Effect::new(move |_| {
        let lost = gl_lost.get();
        if let Some(node) = viewport_ref.get() {
            let _ = node.set_attribute("data-gl-lost", if lost { "true" } else { "false" });
        }
    });
    // Decode workers replaced after a crash, the stored transfer syntax of
    // the frames and (`?debug=1`) their decoding time, for the tests (set on
    // the node: the element is at the macro's attribute limit).
    Effect::new({
        let store = store.clone();
        move |_| {
            store.version();
            if let Some(node) = viewport_ref.get() {
                let restarts = crate::decode_worker::worker_restarts().to_string();
                let _ = node.set_attribute("data-decoder-restarts", &restarts);
                let syntax = store.stored_syntax().unwrap_or_default();
                let _ = node.set_attribute("data-frames-syntax", &syntax);
                // `?debug=1`: mean decoding time of the series' frames in
                // the workers, of all of them and of their middle half, how
                // many frames they cover, and the build.
                if debug {
                    let times = store.decode_times();
                    let ms = |v: Option<f64>| v.map(|ms| format!("{ms:.3}")).unwrap_or_default();
                    let _ = node.set_attribute("data-decode-ms", &ms(times.mean_ms()));
                    let trimmed = ms(times.trimmed_mean_ms());
                    let _ = node.set_attribute("data-decode-trimmed-ms", &trimmed);
                    let frames = times.frames().to_string();
                    let _ = node.set_attribute("data-decode-frames", &frames);
                    let build = if cfg!(debug_assertions) {
                        "debug"
                    } else {
                        "release"
                    };
                    let _ = node.set_attribute("data-build", build);
                }
            }
        }
    });
    // MPR attributes for the tests (BF-04): `data-mpr-pending` while an oblique image is
    // computed (the previous one shows), `data-mpr-generation` of the image drawn.
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        if mpr_pending.get() {
            let _ = node.set_attribute("data-mpr-pending", "true");
        } else {
            let _ = node.remove_attribute("data-mpr-pending");
        }
        match drawn_generation.get() {
            Some(g) => {
                let _ = node.set_attribute("data-mpr-generation", &g.to_string());
            }
            None => {
                let _ = node.remove_attribute("data-mpr-generation");
            }
        }
    });
    // The texts at the edges grow with the viewport (`--overlay-font`).
    Effect::new(move |_| {
        let size = size.get();
        if let Some(node) = viewport_ref.get() {
            crate::components::layout::set_overlay_font(&node, size, device_pixel_ratio());
        }
    });
    // Slab attributes for the tests (BF-04): `data-slab` (`mip:20`) while the cell shows a
    // slab, `data-slab-partial` (`6/11`) while its central frame stands in for it.
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        let shown = shown_slab_text();
        match shown {
            Some(s) => {
                let _ = node.set_attribute("data-slab", &slab_attr(&s.slab));
            }
            None => {
                let _ = node.remove_attribute("data-slab");
            }
        }
        match shown.filter(|s| !s.projected) {
            Some(s) => {
                let partial = format!("{}/{}", s.ready, s.wanted);
                let _ = node.set_attribute("data-slab-partial", &partial);
            }
            None => {
                let _ = node.remove_attribute("data-slab-partial");
            }
        }
    });
    // Dose attributes for the tests, set on the node as the PET's.
    Effect::new(move |_| {
        let Some(node) = viewport_ref.get() else {
            return;
        };
        let now = dose_now.get();
        let alone = own_dose.get();
        let reference = dose_reference();
        let window = dose_window_gy();
        let attributes = [
            (
                "data-dose",
                now.as_ref()
                    .map(|(d, _)| d.dose_series.clone())
                    .unwrap_or_else(|| {
                        if alone {
                            store_uid.with_value(Clone::clone)
                        } else {
                            String::new()
                        }
                    }),
            ),
            (
                "data-dose-instance",
                now.as_ref()
                    .map(|(d, _)| d.instance.clone())
                    .unwrap_or_default(),
            ),
            (
                "data-dose-mode",
                match (alone, dose_fusion.with(Option::is_some)) {
                    (true, _) => "alone",
                    (false, true) => "fusion",
                    _ => "",
                }
                .to_owned(),
            ),
            (
                "data-dose-style",
                now.as_ref()
                    .map(|(d, _)| d.style.key().to_owned())
                    .unwrap_or_default(),
            ),
            (
                "data-dose-ready",
                now.as_ref()
                    .is_some_and(|(_, o)| o.ready().is_some())
                    .to_string(),
            ),
            (
                "data-dose-on-slice",
                dose_on_slice
                    .get()
                    .map(|b| b.to_string())
                    .unwrap_or_default(),
            ),
            ("data-dose-unit", dose_unit().unwrap_or_default()),
            (
                "data-dose-lower",
                window.map(|w| dose_attr(w.0)).unwrap_or_default(),
            ),
            (
                "data-dose-upper",
                window.map(|w| dose_attr(w.1)).unwrap_or_default(),
            ),
            (
                "data-dose-reference",
                reference
                    .as_ref()
                    .map(|r| dose_attr(r.gy))
                    .unwrap_or_default(),
            ),
            (
                "data-dose-reference-source",
                reference
                    .as_ref()
                    .map(|r| r.source.key().to_owned())
                    .unwrap_or_default(),
            ),
            (
                "data-dose-colormap",
                now.as_ref()
                    .map(|(d, _)| d.colormap.key().to_owned())
                    .unwrap_or_default(),
            ),
            (
                "data-dose-opacity",
                now.as_ref()
                    .map(|(d, _)| format!("{:.2}", d.opacity))
                    .unwrap_or_default(),
            ),
            (
                "data-dose-visible",
                now.as_ref()
                    .map(|(d, _)| d.visible.to_string())
                    .unwrap_or_default(),
            ),
            // A dose error, and the differences its wash hides (Gy).
            (
                "data-dose-error",
                now.as_ref()
                    .map(|(d, _)| d.error.to_string())
                    .unwrap_or_default(),
            ),
            (
                "data-dose-band",
                now.as_ref()
                    .zip(reference.as_ref())
                    .and_then(|((d, _), r)| wash_band_gy(d, r.gy))
                    .map(dose_attr)
                    .unwrap_or_default(),
            ),
        ];
        for (name, value) in attributes {
            let _ = node.set_attribute(name, &value);
        }
    });
    let attr_voi = move |f: fn(&VoiWindow) -> f64| {
        move || state.with(|s| s.voi.map(|v| format!("{:.0}", f(&v))).unwrap_or_default())
    };

    view! {
        <div
            class="viewport"
            node_ref=viewport_ref
            data-testid=format!("viewport-{index}")
            data-total=total
            data-loaded=loaded
            data-slice=move || state.with(|s| s.slice.map(|i| i.to_string()).unwrap_or_default())
            data-ww=attr_voi(|v| v.width)
            data-wc=attr_voi(|v| v.center)
            data-scale=move || css_camera().map(|c| format!("{:.4}", c.scale)).unwrap_or_default()
            data-center=move || state.with(|s| s.camera.map(|c| format!("{:.2},{:.2}", c.center.0, c.center.1)).unwrap_or_default())
            data-rendered=move || rendered.get().to_string()
            data-invert=move || state.with(|s| s.invert).to_string()
            data-pr=move || presentation.with(|pr| pr.as_ref().map(|pr| pr.sop_instance_uid.clone()).unwrap_or_default())
            data-pr-graphics=move || {
                let hidden = hidden_layers.get();
                image_pr.with(|pr| pr.as_ref().map_or(0, |pr| drawn_count(pr, &hidden))).to_string()
            }
            data-pr-applies=move || image_pr.with(Option::is_some).to_string()
            data-quarter-turns=move || state.with(|s| s.camera.map(|c| c.quarter_turns.to_string()).unwrap_or_default())
            data-flip-h=move || state.with(|s| s.camera.map(|c| c.flip_h.to_string()).unwrap_or_default())
            data-seg-voxels={
                let store = store.clone();
                move || {
                    stack.track();
                    store.source_store().segmentation().map(|seg| seg.voxels().get().to_string())
                }
            }
            data-seg-all-voxels={
                let store = store.clone();
                move || {
                    stack.track();
                    let layers = store.source_store().segmentations();
                    layers.iter().map(|seg| seg.voxels().get()).sum::<usize>().to_string()
                }
            }
            data-seg-shown=move || shown_labels.get().to_string()
            data-frames={
                let store = store.clone();
                move || {
                    store.version();
                    store.frames_label()
                }
            }
            data-decoder={
                let store = store.clone();
                move || {
                    store.version();
                    crate::decode_worker::decoder_in_use().unwrap_or("")
                }
            }
            data-series-number=series_number
            data-draw-ms=move || debug.then(|| format!("{:.3}", metrics.get().0))
            data-input-latency-ms=move || debug.then(|| format!("{:.1}", metrics.get().1))
            data-input-latency-mean-ms=move || debug.then(|| format!("{:.1}", metrics.get().2))
        >
            <canvas
                node_ref=canvas_ref
                class:rt-pointer=move || rt_hovered.with(Option::is_some)
                on:pointerdown=on_pointer_down
                on:pointermove=move |ev: PointerEvent| {
                    let offset = pointer_offset(&ev);
                    hover.set(Some(offset));
                    let value = pet_value_at(offset);
                    if pet_value.get_untracked() != value {
                        pet_value.set(value);
                    }
                    let value = dose_value_at(offset);
                    if dose_value.get_untracked() != value {
                        dose_value.set(value);
                    }
                    let value = heat_value_at(offset);
                    if heat_value.get_untracked() != value {
                        heat_value.set(value);
                    }
                    if tool.get_untracked().uses_brush() {
                        cursor.set(Some(offset));
                    }
                    if drag.get_value().is_none() && tool.get_untracked() == Tool::Angle {
                        hover_annotation(offset, false);
                    }
                    // The ghost segment of a polygon or polyline follows the pointer.
                    if drag.get_value().is_none()
                        && trace.with_untracked(Option::is_some)
                        && let Some(kind) = tool.get_untracked().annotation_kind()
                    {
                        trace_hover(kind, Input::Hover(offset), offset);
                    }
                    on_pointer_move(ev);
                }
                // A double-click closes a polygon or a polyline (its second
                // press's duplicate vertex dropped).
                on:dblclick=move |ev: web_sys::MouseEvent| {
                    let chosen = tool.get_untracked();
                    if matches!(chosen, Tool::Polygon | Tool::Polyline)
                        && let Some(kind) = chosen.annotation_kind()
                    {
                        handle_tolerance.set_value(HANDLE_TOLERANCE_PX);
                        trace_close(kind, Input::Close { double: true }, pointer_offset(&ev));
                    }
                }
                on:pointerleave=move |_| {
                    hover.set(None);
                    cursor.set(None);
                    pet_value.set(None);
                    dose_value.set(None);
                    heat_value.set(None);
                }
                on:pointerup=on_pointer_up.clone()
                on:pointercancel=on_pointer_up
                on:wheel=on_wheel
                on:contextmenu=|ev| ev.prevent_default()
            ></canvas>
            <IsodoseLayer
                index=index
                source=isodose_source
                key=section_key.into()
                view=layer_view
                debug=debug
            />
            {plan_marks.map(|marks| view! {
                <crate::components::plan_layer::PlanLayer
                    marks=marks
                    key=section_key.into()
                    view=layer_view
                />
            })}
            {rt_sections.map(|sections| view! {
                <RtLayer
                    sections=sections
                    hovered=rt_hovered.into()
                    key=section_key.into()
                    view=layer_view
                    settings=rt_settings.unwrap_or_else(|| Signal::stored(RtSettings::default()))
                    debug=debug
                />
            })}
            {move || {
                let (x, y) = cursor.get()?;
                if !tool.get().uses_brush() {
                    return None;
                }
                let (rx, ry) = brush_radii();
                let scale = css_camera()?.scale;
                let aspect = state.with(|s| s.camera.map_or(1.0, |c| c.pixel_aspect));
                let (w, h) = (2.0 * rx * scale, 2.0 * ry * scale * aspect);
                Some(view! {
                    <div
                        class="brush-cursor"
                        style=format!("left: {:.1}px; top: {:.1}px; width: {w:.1}px; height: {h:.1}px", x - w / 2.0, y - h / 2.0)
                    ></div>
                })
            }}
            {move || {
                scissors.get().map(|((x0, y0), (x1, y1))| {
                    view! {
                        <div
                            class="scissors-rect"
                            style=format!(
                                "left: {:.1}px; top: {:.1}px; width: {:.1}px; height: {:.1}px",
                                x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs(),
                            )
                        ></div>
                    }
                })
            }}
            {move || {
                contour.with(|points| {
                    let points = points.as_ref()?;
                    let path = points
                        .iter()
                        .map(|(x, y)| format!("{x:.1},{y:.1}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    Some(view! {
                        <svg class="contour-layer" xmlns="http://www.w3.org/2000/svg">
                            <polygon
                                class="contour-draft"
                                class:erase=contour_erase.get_value()
                                data-testid="contour-draft"
                                points=path
                            />
                        </svg>
                    })
                })
            }}
            <AnnotationLayer annotations=annotations draft=draft view=layer_view highlight=highlight trace=trace.into() />
            <Show when=move || own_pet.with(Option::is_some) || fusion.with(Option::is_some)>
                <ColorScale
                    colormap=Signal::derive(move || pet_colormap().unwrap_or(Colormap::HotIron))
                    window=Signal::derive(pet_window)
                    unit=Signal::derive(move || pet_unit().unwrap_or_default())
                    status=pet_status
                />
            </Show>
            <Show when=move || dose_style() == Some(DoseStyle::Wash) && (own_dose.get() || dose_fusion.with(Option::is_some))>
                <ColorScale
                    colormap=Signal::derive(dose_colormap)
                    window=Signal::derive(dose_window_shown)
                    unit=Signal::derive(move || dose_unit().unwrap_or_default())
                    status=dose_status
                    class=dose_scale_class
                    status_testid="dose-scale-status"
                />
            </Show>
            <Show when=move || dose_style() == Some(DoseStyle::Lines) && dose_now.with(Option::is_some)>
                <IsodoseLegend
                    rows=legend_rows
                    reference=legend_reference
                    status=dose_status
                    class=dose_scale_class
                />
            </Show>
            // Values under the pointer, bottom centre: heatmaps, dose, PET.
            <div class="value-lines">
                {move || heat_value.get().map(|text| view! {
                    <div class="pet-value seg-value" data-testid="seg-value">{text}</div>
                })}
                {move || dose_value.get().map(|text| view! {
                    <div class="pet-value dose-value" data-testid="dose-value">{text}</div>
                })}
                {move || pet_value.get().map(|text| view! {
                    <div class="pet-value" data-testid="pet-value">{text}</div>
                })}
            </div>
            {pr_available.map(|available| {
                let series_uid = store.series_uid().to_owned();
                let on_choose = on_choose_pr.unwrap_or_else(|| Callback::new(|_| {}));
                let error_of = pr_error.unwrap_or_else(|| Callback::new(|_| None));
                let applied = pr_applied.unwrap_or_else(|| Signal::stored(None));
                view! {
                    <Show when=move || available.with(|l| !l.is_empty())>
                        <PresentationMenu
                            available=available
                            applied=applied
                            applies=Signal::derive(move || image_pr.with(Option::is_some))
                            document=Signal::derive(move || presentation.get().map(Ok))
                            hidden_layers=hidden_layers_signal
                            on_choose=on_choose
                            error_of=error_of
                            series_uid=series_uid.clone()
                            extra_notices=Signal::derive(move || {
                                if window_unmapped.get() {
                                    vec![Notice::WindowNotRescaled]
                                } else {
                                    Vec::new()
                                }
                            })
                        />
                    </Show>
                }
            })}
            {move || {
                // Slices the applied state references, ticked on the scrollbar.
                let len = stack.with(|s| s.as_ref().map_or(0, |s| s.len()));
                if len < 2 {
                    return None;
                }
                let slices = pr_slices.get()?;
                let height = f64::from(size.get().1).max(200.0);
                let mut seen = std::collections::HashSet::new();
                let ticks = slices
                    .into_iter()
                    .map(|slice| slice as f64 / (len - 1) as f64)
                    .filter(|at| seen.insert((at * height).round() as i64))
                    .map(|at| {
                        view! {
                            <span
                                class="pr-tick"
                                data-testid="pr-tick"
                                style=format!("top: {:.3}%", at * 100.0)
                            ></span>
                        }
                    })
                    .collect_view();
                Some(view! { <div class="pr-ticks">{ticks}</div> })
            }}
            <PresentationLayer
                presentation=Signal::from(image_pr)
                view=layer_view
                hidden_layers=hidden_layers
            />
            {store.mpr().is_some().then(|| view! {
                <crate::components::crosshair_layer::CrosshairLayer
                    store=store.clone()
                    view=layer_view
                    crosshair=crosshair
                    tool=tool
                    viewport=viewport_ref
                    canvas=canvas_ref
                    hover=hover.into()
                />
            })}
            {reference.map(|source| view! {
                <crate::components::reference_layer::ReferenceLayer
                    store=store.clone()
                    source=source
                    stack=stack.into()
                    view=layer_view
                />
            })}
            {corner("overlay-tl", "top-left", |t| t.top_left)}
            <div class="overlay top-right" data-testid="overlay-tr">
                {move || {
                    overlay().map(|t| t.top_right).unwrap_or_default().into_iter().map(|line| view! { <div>{overlay_line(&line)}</div> }).collect_view()
                }}
                <KeyImageBadge titles=key_titles />
            </div>
            <div class="overlay bottom-left" data-testid="overlay-bl">
                {move || pixel_value().map(|text| view! { <div class="pixel-value" data-testid="pixel-value">{text}</div> })}
                {move || {
                    overlay().map(|t| t.bottom_left).unwrap_or_default().into_iter().map(|line| view! { <div>{overlay_line(&line)}</div> }).collect_view()
                }}
            </div>
            {corner("overlay-br", "bottom-right", |t| t.bottom_right)}
            {marker("orientation-top", "top", 0)}
            {marker("orientation-right", "right", 1)}
            {marker("orientation-bottom", "bottom", 2)}
            {marker("orientation-left", "left", 3)}
            {move || {
                scale().filter(|(px, _)| *px > 0.0).map(|(px, label)| {
                    view! {
                        <div class="scale-bar" style=format!("width: {px:.0}px")>
                            <span>{label}</span>
                        </div>
                    }
                })
            }}
            {move || {
                let loading = stack.get().is_some_and(|s: Arc<ImageStack>| !s.is_empty())
                    && !rendered.get()
                    && error.with(Option::is_none);
                loading.then(|| view! { <div class="viewport-status">{tr("Chargement…")}</div> })
            }}
            {move || error.get().map(|e| view! { <div class="viewport-status error">{e}</div> })}
            {
                let store = store.clone();
                move || frames_fallback(&store)
            }
            {debug.then(|| view! {
                <div class="overlay debug" data-testid="debug-stats">
                    {move || {
                        let (draw, max, mean) = metrics.get();
                        format!("Rendu {draw:.2} ms · latence {mean:.1} ms (max {max:.1} ms)")
                    }}
                </div>
            })}
            <input
                type="range"
                class="stack-scrollbar"
                data-testid="stack-scrollbar"
                aria-label=move || tr("Coupe")
                min="0"
                max=move || state.with(|s| s.len.saturating_sub(1)).to_string()
                prop:value=move || state.with(|s| s.slice.unwrap_or(0)).to_string()
                on:input=move |ev| {
                    if let Ok(slice) = event_target_value(&ev).parse::<usize>() {
                        state.update(|s| s.step(slice as i64 - s.slice.unwrap_or(0) as i64));
                    }
                }
            />
        </div>
    }
}

/// The notice of a series whose frames the server transcodes (tracked):
/// the whole text clipped to the corner, and in its tooltip.
pub fn frames_fallback(store: &SeriesStore) -> Option<impl IntoView + use<>> {
    store.version();
    let text = store.fallback()?.text();
    let title = text.clone();
    Some(view! {
        <div class="frames-fallback" data-testid="frames-fallback" title=title>
            {text}
        </div>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_window_sits_between_pr_and_file() {
        use crate::presentations::voi_update;
        let w = |center: f64, width: f64| VoiWindow {
            center,
            width,
            function: oxideviewer_core::image::VoiFunction::Linear,
        };
        let (file, preferred) = (w(40.0, 400.0), w(-600.0, 1500.0));
        // No presentation state: the preference over the file, the file over the range.
        assert_eq!(
            opening_voi(Some(file), Some(preferred), (0.0, 10.0)),
            preferred
        );
        assert_eq!(opening_voi(Some(file), None, (0.0, 10.0)), file);
        assert_eq!(opening_voi(None, None, (0.0, 10.0)), w(5.0, 10.0));
        let initial = Some(opening_voi(Some(file), Some(preferred), (0.0, 10.0)));
        assert_eq!(
            voi_update(None, false, None, initial, None, Default::default()),
            Some(Some(preferred))
        );
        // The user's own window stays.
        assert_eq!(
            voi_update(None, true, Some(file), initial, None, Default::default()),
            None
        );
    }

    #[test]
    fn tool_ids_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for t in Tool::ALL {
            assert_eq!(Tool::from_id(t.id()), Some(t));
            assert!(seen.insert(t.id()), "{} twice", t.id());
        }
        assert_eq!(Tool::from_id("brosse"), None);
        // The ids are the suffixes of the buttons' `data-testid`.
        let toolbar = include_str!("toolbar.rs");
        let panel = include_str!("segmentation_panel.rs");
        for t in Tool::ALL {
            let testid = format!("\"tool-{}\"", t.id());
            assert!(
                toolbar.contains(&testid) || panel.contains(&testid),
                "no button {testid}"
            );
        }
    }

    #[test]
    fn default_candidates() {
        let candidates: Vec<&str> = Tool::ALL
            .into_iter()
            .filter(|t| t.is_default_candidate())
            .map(Tool::id)
            .collect();
        assert_eq!(
            candidates,
            [
                "wl",
                "pan",
                "zoom",
                "scroll",
                "length",
                "ellipse",
                "probe",
                "angle",
                "cobb",
                "polyline",
                "rectangle",
                "polygon",
                "freehand",
                "arrow"
            ]
        );
        assert!(!Tool::Brush.is_default_candidate());
        assert!(!Tool::Crosshair.is_default_candidate());
        assert!(Tool::Crosshair.is_toolbar());
    }

    /// 16 slices of 16 × 16 pixels of 1 mm, `orientation`, slice `k` at `position(k)`.
    fn stack(
        uid: &str,
        frame: Option<&str>,
        orientation: [f64; 6],
        position: impl Fn(f64) -> [f64; 3],
    ) -> ImageStack {
        use oxideviewer_core::json::DicomJson;
        ImageStack::from_series(
            (0..16)
                .map(|k| {
                    let mut json = serde_json::json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": [uid]},
                        "00080018": {"vr": "UI", "Value": [format!("{uid}.{k}")]},
                        "00280010": {"vr": "US", "Value": [16]},
                        "00280011": {"vr": "US", "Value": [16]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": position(f64::from(k))},
                        "00200037": {"vr": "DS", "Value": orientation},
                        "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                    });
                    if let Some(frame) = frame {
                        json["00200052"] = serde_json::json!({"vr": "UI", "Value": [frame]});
                    }
                    InstanceMeta::from_json(&DicomJson::from_value(json).unwrap()).unwrap()
                })
                .collect(),
        )
    }

    #[test]
    fn the_crosshair_stays_in_its_patient_space() {
        assert!(same_space(Some("F"), Some("F")));
        assert!(!same_space(Some("F"), Some("G")));
        assert!(same_space(None, Some("G")));
        assert!(same_space(Some("F"), None));
    }

    #[test]
    fn reference_lines_across_studies_need_one_known_frame() {
        let axial = stack("ax", Some("F"), [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], |k| {
            [-8.0, -8.0, 2.0 * k]
        });
        let coronal = |uid, frame| {
            stack(uid, frame, [1.0, 0.0, 0.0, 0.0, 0.0, -1.0], |k| {
                [-8.0, -8.0 + k, 30.0]
            })
        };
        let (same, unknown, other) = (
            coronal("same", Some("F")),
            coronal("unknown", None),
            coronal("other", Some("G")),
        );
        let source = ReferenceSource::new("ax", Some("current"), &axial, 8, false).unwrap();
        let line = |source: &ReferenceSource, uid, study, stack| {
            source.lines_on(uid, Some(study), stack, 8, false).is_some()
        };
        // One study: today's rule, a frame unknown on one side does not stop the line.
        assert!(line(&source, "same", "current", &same));
        assert!(line(&source, "unknown", "current", &unknown));
        assert!(!line(&source, "other", "current", &other));
        // Two studies: the same frame, known on both sides, only.
        assert!(line(&source, "same", "prior", &same));
        assert!(!line(&source, "unknown", "prior", &unknown));
        assert!(!line(&source, "other", "prior", &other));
        let unframed = stack("ax2", None, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0], |k| {
            [-8.0, -8.0, 2.0 * k]
        });
        let source = ReferenceSource::new("ax2", Some("current"), &unframed, 8, false).unwrap();
        assert!(!line(&source, "same", "prior", &same));
        assert!(line(&source, "same", "current", &same));
    }

    #[test]
    fn one_reset_for_the_key_the_button_and_the_double_tap() {
        use crate::mpr_orientations::MprOrientations;
        use oxideviewer_core::mpr::MprOrientation;
        let slab = Slab {
            mode: SlabMode::Mip,
            thickness_mm: 10.0,
        };
        let state = RwSignal::new(ViewState {
            len: 40,
            slice: Some(12),
            slab: Some(slab),
            invert: true,
            ..ViewState::default()
        });
        let orientations = MprOrientations::new();
        let turned = MprOrientation::IDENTITY.rotated_about(Vec3::new(0.0, 0.0, 1.0), 0.5);
        orientations.set("2", turned);
        orientations.set("3", turned);
        let mut p = PetDisplay::fusion("pt", "2");
        p.window = Some((1.0, 4.0));
        p.opacity = 0.9;
        let pet = RwSignal::new(Some(p.clone()));
        let mut d = DoseDisplay::fusion("rd", "i", "2");
        d.window_pct = Some((10.0, 90.0));
        d.opacity = 0.2;
        let dose = RwSignal::new(Some(d.clone()));
        reset_cell(state, Some("2"), Some(orientations), pet, dose);
        let s = state.get_untracked();
        assert_eq!((s.len, s.slice, s.slab), (40, Some(12), Some(slab)));
        assert!(!s.invert);
        // The shown base's orientation only.
        assert!(orientations.get_untracked("2").is_identity());
        assert!(!orientations.get_untracked("3").is_identity());
        let p2 = pet.get_untracked().unwrap();
        assert_eq!(
            (p2.window, p2.opacity, p2.visible),
            (None, crate::fusion::DEFAULT_OPACITY, p.visible)
        );
        let d2 = dose.get_untracked().unwrap();
        assert_eq!(
            (d2.window_pct, d2.opacity),
            (None, crate::dose::DEFAULT_DOSE_OPACITY)
        );
        // An acquired series: no orientation touched, nothing to do without overlays.
        let none = RwSignal::new(None::<PetDisplay>);
        let no_dose = RwSignal::new(None::<DoseDisplay>);
        reset_cell(state, None, Some(orientations), none, no_dose);
        assert!(!orientations.get_untracked("3").is_identity());
    }

    fn rotated() -> ImagePresentation {
        ImagePresentation {
            voi: None,
            shape: oxideviewer_core::pr::LutShape::Identity,
            shutter: Default::default(),
            displayed_area: None,
            spatial: oxideviewer_core::pr::Spatial {
                rotation: 90,
                flip: true,
            },
            graphics: Vec::new(),
            texts: Vec::new(),
            overlays: Vec::new(),
            shutter_overlay: None,
            palette: None,
        }
    }

    #[test]
    fn after_a_user_zoom_the_orientation_still_follows_the_image() {
        let pr = rotated();
        let state_orientation = (3, true, false);
        let plain = (0, false, false);
        // Unreferenced image, camera oriented by the state: plain again.
        assert_eq!(
            orientation_after_user_camera(None, true, false, state_orientation),
            Some(plain)
        );
        // Back on a referenced image: the state's orientation.
        assert_eq!(
            orientation_after_user_camera(Some(&pr), false, false, plain),
            Some(state_orientation)
        );
        // Already right: nothing to write (no effect loop).
        assert_eq!(
            orientation_after_user_camera(Some(&pr), true, false, state_orientation),
            None
        );
        // Never oriented by a state: left alone.
        assert_eq!(
            orientation_after_user_camera(None, false, false, (1, false, true)),
            None
        );
        // The user's own orientation always stays.
        assert_eq!(
            orientation_after_user_camera(None, true, true, state_orientation),
            None
        );
        assert_eq!(
            orientation_after_user_camera(Some(&pr), false, true, plain),
            None
        );
    }

    #[test]
    fn draw_stats_mean_draw_and_max_input_latency() {
        let mut s = DrawStats::default();
        s.record(0.0, 1.0, None);
        s.record(10.0, 13.0, Some(9.0));
        s.record(20.0, 22.0, Some(21.5));
        assert_eq!(s.mean_draw_ms(), 2.0);
        assert_eq!(s.max_latency_ms(), 4.0);
        assert_eq!(s.mean_latency_ms(), 2.25);
        for i in 0..100 {
            s.record(f64::from(i), f64::from(i), Some(f64::from(i)));
        }
        assert_eq!(s.durations.len(), STATS_WINDOW);
        assert_eq!(s.max_latency_ms(), 0.0);
    }

    #[test]
    fn window_sync_never_crosses_grey_and_colour() {
        assert_eq!(window_sync(false, false, true), WindowSync::Window);
        assert_eq!(window_sync(false, false, false), WindowSync::Nothing);
        assert_eq!(window_sync(true, true, false), WindowSync::Colour);
        assert_eq!(window_sync(true, false, true), WindowSync::Nothing);
        assert_eq!(window_sync(false, true, true), WindowSync::Nothing);
    }

    #[test]
    fn reset_gives_back_the_colours() {
        let mut s = ViewState {
            color: ColorAdjust::new(0.2, 2.0),
            user_color: true,
            ..ViewState::default()
        };
        s.reset();
        assert!(s.color.is_identity() && !s.user_color);
    }

    #[test]
    fn step_clamps_to_stack() {
        let mut s = ViewState {
            len: 3,
            slice: Some(1),
            ..ViewState::default()
        };
        s.step(5);
        assert_eq!(s.slice, Some(2));
        s.step(-9);
        assert_eq!(s.slice, Some(0));
        let mut empty = ViewState::default();
        empty.step(1);
        assert_eq!(empty.slice, None);
    }

    #[test]
    fn show_slice_clamps_against_the_new_stack_not_the_previous_one() {
        // The cell showed a 3-slice series; a 64-slice one is assigned to it.
        let mut s = ViewState {
            len: 3,
            slice: Some(1),
            ..ViewState::default()
        };
        s.show_slice(20, 64);
        assert_eq!((s.len, s.slice), (64, Some(20)));
        // And the other way round: a longer previous series.
        s.show_slice(40, 32);
        assert_eq!((s.len, s.slice), (32, Some(31)));
        // Stack not known yet: the slice is stored as is.
        let mut unknown = ViewState::default();
        unknown.show_slice(7, 0);
        assert_eq!(unknown.slice, Some(7));
    }

    #[test]
    fn advance_and_retreat_wrap_and_reset_keeps_slice() {
        let mut s = ViewState {
            len: 2,
            slice: Some(1),
            invert: true,
            user_camera: true,
            user_voi: true,
            user_orientation: true,
            ..ViewState::default()
        };
        s.advance_wrapping();
        assert_eq!(s.slice, Some(0));
        s.retreat_wrapping();
        assert_eq!(s.slice, Some(1));
        s.retreat_wrapping();
        assert_eq!(s.slice, Some(0));
        s.reset();
        assert_eq!(
            (
                s.len,
                s.slice,
                s.invert,
                s.user_camera,
                s.user_voi,
                s.user_orientation
            ),
            (2, Some(0), false, false, false, false)
        );
        // Unknown length: nothing moves.
        let mut empty = ViewState::default();
        empty.retreat_wrapping();
        assert_eq!(empty.slice, None);
    }

    #[test]
    fn r_keeps_the_slab_and_another_series_drops_it() {
        let slab = Slab::new(SlabMode::Mip, 20.0);
        let mut s = ViewState {
            len: 64,
            slice: Some(32),
            slab,
            invert: true,
            ..ViewState::default()
        };
        s.reset();
        assert_eq!((s.slab, s.slice, s.invert), (slab, Some(32), false));
        // A cell given another series starts from the default state (`assign` in
        // `pages/viewer.rs`): no slab.
        assert_eq!(ViewState::default().slab, None);
    }
}
