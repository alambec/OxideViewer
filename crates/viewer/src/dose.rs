//! RT Dose in the viewer: what each cell shows of a dose series
//! (`DoseDisplay`: dose wash or isodose lines, scales), the dose volumes of
//! the workspace (`DoseVolumes`, one per shown instance), the plans their
//! prescription comes from (`DosePlans`), and the pure rules of the
//! interface.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::fusion::{
    BaseCandidate, NoBase, VolumeStats, choose_base_own_study_first, overlap_mm,
};
use oxideviewer_core::isodose::{
    IsodoseLevel, MAX_LEVELS, PRESET_ERROR, PRESET_STANDARD, error_color, isodose_color, levels,
};
use oxideviewer_core::rtdose::{
    DEFAULT_ERROR_BAND_PCT, DEFAULT_WINDOW_PCT, DoseInfo, DoseSummation, DoseType, DoseUnits,
    ERROR_WINDOW_PCT, choose_instance, dose_window, is_rtdose, largest_magnitude,
};
use oxideviewer_core::rtplan::{
    MaximumWhy, PlanUnavailable, ReferenceDose, ReferenceSource, RtPlan, decode_rtplan,
    reference_dose,
};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::SeriesSummary;
use oxideviewer_core::volume::Volume;
use oxideviewer_dicomweb::DicomWebClient;

use crate::fusion::{mpr_source, window_after_drag};
use crate::i18n::{tr, trf};
use crate::overlay_volumes::{
    OVERLAY_BUDGET_BYTES, OverlayKey, OverlayVolumeState, OverlayVolumes,
};

/// Opacity of a new dose wash.
pub const DEFAULT_DOSE_OPACITY: f64 = 0.5;

/// Whether a series holds RT Dose instances.
pub fn is_dose_series(series: &SeriesSummary) -> bool {
    series.modality.trim() == "RTDOSE"
}

/// How a cell shows its dose series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoseMode {
    /// Over an anatomical series (the cell's series).
    Fusion,
    /// The dose series itself (the cell's series).
    Alone,
}

/// Dose wash or isodose lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoseStyle {
    Wash,
    Lines,
}

impl DoseStyle {
    pub fn key(self) -> &'static str {
        match self {
            DoseStyle::Wash => "wash",
            DoseStyle::Lines => "lines",
        }
    }
}

/// Unit the scales are shown and typed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoseUnitChoice {
    Gy,
    /// Milligray: only for a dose in Gy (`for_units`), a relative dose stays
    /// in its own unit.
    MilliGy,
    Percent,
}

impl DoseUnitChoice {
    /// The value of the unit selector.
    pub fn key(self) -> &'static str {
        match self {
            DoseUnitChoice::Gy => "gy",
            DoseUnitChoice::MilliGy => "mgy",
            DoseUnitChoice::Percent => "percent",
        }
    }

    pub fn from_key(key: &str) -> Option<DoseUnitChoice> {
        match key {
            "gy" => Some(DoseUnitChoice::Gy),
            "mgy" => Some(DoseUnitChoice::MilliGy),
            "percent" => Some(DoseUnitChoice::Percent),
            _ => None,
        }
    }

    /// The unit shown for a dose in `units`: mGy only for a dose in Gy
    /// (never « mGy » for a relative dose: it stays in its own unit).
    pub fn for_units(self, units: &DoseUnits) -> DoseUnitChoice {
        if self == DoseUnitChoice::MilliGy && !units.is_absolute() {
            DoseUnitChoice::Gy
        } else {
            self
        }
    }

    /// What a dose in the file's unit is multiplied by to be shown: 1 in
    /// Gy, 1000 in mGy; `None` in % of the reference.
    pub fn factor(self) -> Option<f64> {
        match self {
            DoseUnitChoice::Gy => Some(1.0),
            DoseUnitChoice::MilliGy => Some(1000.0),
            DoseUnitChoice::Percent => None,
        }
    }

    /// The factor of the doses written in this unit (a dose beside a
    /// percentage stays in the file's unit): 1000 in mGy, else 1.
    pub fn dose_factor(self) -> f64 {
        self.factor().unwrap_or(1.0)
    }

    /// Label of the doses written in this unit: « mGy », else the file's
    /// unit (`for_units` first).
    pub fn dose_label(self, units: &DoseUnits) -> String {
        match self.for_units(units) {
            DoseUnitChoice::MilliGy => "mGy".into(),
            _ => units.label(),
        }
    }
}

/// The dose series of a cell and how it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct DoseDisplay {
    pub dose_series: String,
    /// SOP Instance UID of the instance shown.
    pub instance: String,
    pub mode: DoseMode,
    /// The anatomical series it is overlaid on.
    pub base: Option<String>,
    pub style: DoseStyle,
    pub unit: DoseUnitChoice,
    /// The unit follows the dose (`fit_unit`: mGy below 1 Gy, else Gy)
    /// until the user chooses one.
    pub unit_auto: bool,
    /// Reference dose typed by the user, in Gy; `None`: automatic.
    pub reference: Option<f64>,
    pub colormap: Colormap,
    /// Window of the wash, in % of the reference; `None`: 10–110 %.
    pub window_pct: Option<(f64, f64)>,
    pub opacity: f64,
    pub levels: Vec<IsodoseLevel>,
    pub visible: bool,
    /// The instance shown is a dose error (Dose Type ERROR): signed
    /// differences, a window about 0, levels drawn on both sides
    /// (`fit_to_type` keeps it in step with the instance).
    pub error: bool,
    /// Differences hidden in the wash of a dose error, in % of the
    /// reference: `|error| ≤ band` is transparent.
    pub band_pct: f64,
    /// Isodose lines carry their level (2D only).
    pub labels: bool,
}

impl DoseDisplay {
    pub fn fusion(dose_series: &str, instance: &str, base: &str) -> DoseDisplay {
        DoseDisplay {
            mode: DoseMode::Fusion,
            base: Some(base.to_owned()),
            ..DoseDisplay::alone(dose_series, instance)
        }
    }

    pub fn alone(dose_series: &str, instance: &str) -> DoseDisplay {
        DoseDisplay {
            dose_series: dose_series.to_owned(),
            instance: instance.to_owned(),
            mode: DoseMode::Alone,
            base: None,
            style: DoseStyle::Wash,
            unit: DoseUnitChoice::Gy,
            unit_auto: true,
            reference: None,
            colormap: Colormap::Rainbow,
            window_pct: None,
            opacity: DEFAULT_DOSE_OPACITY,
            levels: levels(&PRESET_STANDARD),
            visible: true,
            error: false,
            band_pct: DEFAULT_ERROR_BAND_PCT,
            labels: true,
        }
    }

    /// The unit shown for a dose in `units` (`DoseUnitChoice::for_units`).
    pub fn shown_unit(&self, units: Option<&DoseUnits>) -> DoseUnitChoice {
        units.map_or(self.unit, |u| self.unit.for_units(u))
    }

    /// Window of the wash, in % of the reference: 10–110 % for a dose,
    /// −100–100 % (0 in the middle of the table) for a dose error.
    pub fn window(&self) -> (f64, f64) {
        self.window_pct.unwrap_or(if self.error {
            ERROR_WINDOW_PCT
        } else {
            DEFAULT_WINDOW_PCT
        })
    }

    /// The same dose, with its settings, overlaid on `base` (another series
    /// of its frame of reference the cell now shows).
    pub fn rebased(&self, base: &str) -> DoseDisplay {
        DoseDisplay {
            mode: DoseMode::Fusion,
            base: Some(mpr_source(base).to_owned()),
            ..self.clone()
        }
    }
}

/// Puts `d` in step with the type of the instance it shows (`error`: a
/// dose error): on a change, the settings that depend on it go back to
/// that type's defaults — table (diverging for an error, rainbow else),
/// window, hidden band, levels (both sides of 75/50/25 % for an error) and
/// a typed reference (a dose's reference is not an error's); `false` when
/// nothing changed (the display already fits).
pub fn fit_to_type(d: &mut DoseDisplay, error: bool) -> bool {
    if d.error == error {
        return false;
    }
    d.error = error;
    d.colormap = if error {
        Colormap::Diverging
    } else {
        Colormap::Rainbow
    };
    d.window_pct = None;
    d.band_pct = DEFAULT_ERROR_BAND_PCT;
    d.levels = levels(if error {
        &PRESET_ERROR
    } else {
        &PRESET_STANDARD
    });
    d.reference = None;
    true
}

/// Largest dose below which the automatic unit is the milligray.
pub const MILLIGRAY_BELOW_GY: f64 = 1.0;

/// The unit a dose whose largest value (in absolute value, for a dose
/// error) is `largest` opens in: mGy below `MILLIGRAY_BELOW_GY` for a dose
/// in Gy, else Gy (a relative dose, or one without a positive maximum).
pub fn automatic_unit(largest: f64, units: &DoseUnits) -> DoseUnitChoice {
    if units.is_absolute() && largest.is_finite() && largest > 0.0 && largest < MILLIGRAY_BELOW_GY {
        DoseUnitChoice::MilliGy
    } else {
        DoseUnitChoice::Gy
    }
}

/// Puts the unit of `d` in step with its dose's `largest` value while the
/// user has not chosen one (`unit_auto`); `false` when nothing changed.
pub fn fit_unit(d: &mut DoseDisplay, largest: f64, units: &DoseUnits) -> bool {
    if !d.unit_auto {
        return false;
    }
    let unit = automatic_unit(largest, units);
    if d.unit == unit {
        return false;
    }
    d.unit = unit;
    true
}

/// Whether instance `sop` of `stack` is a dose error.
pub fn instance_is_error(stack: &ImageStack, sop: &str) -> Option<bool> {
    let index = instance_index(stack, sop)?;
    Some(
        DoseInfo::from_instance(&stack.instances[index])
            .dose_type
            .is_error(),
    )
}

/// Name of a dose type, for the « Dose » tab.
pub fn dose_type_text(t: &DoseType) -> String {
    match t {
        DoseType::Physical => tr("physique").to_owned(),
        DoseType::Effective => tr("effective (pondérée biologiquement)").to_owned(),
        DoseType::Error => tr("écart de dose (ERROR)").to_owned(),
        DoseType::Other(v) if v.is_empty() => tr("non précisé").to_owned(),
        DoseType::Other(v) => v.clone(),
    }
}

/// Switches between dose wash and isodose lines, keeping the settings.
pub fn toggle_style(d: &mut DoseDisplay) {
    d.style = match d.style {
        DoseStyle::Wash => DoseStyle::Lines,
        DoseStyle::Lines => DoseStyle::Wash,
    };
}

/// Whether a cell keeps its dose display when it is given `series`: the
/// dose series or the series it is overlaid on (an MPR plane of either
/// counts).
pub fn keeps_dose(display: &DoseDisplay, series: &str) -> bool {
    let source = mpr_source(series);
    source == display.dose_series || Some(source) == display.base.as_deref().map(mpr_source)
}

/// A dose volume ready to overlay: one instance of a dose series.
#[derive(Debug)]
pub struct DoseVolume {
    pub volume: Volume,
    pub info: DoseInfo,
    /// Largest dose of the grid.
    pub maximum: f64,
    /// Smallest value of the grid (negative where a dose error is an
    /// underdose).
    pub minimum: f64,
}

impl DoseVolume {
    /// What the 3D view divides the dose by before uploading it in half
    /// floats (`v / texture_scale`, as `PetVolume::texture_scale`):
    /// `automatic_reference` (the maximum of a dose, the largest difference
    /// of a dose error), known since the volume was built (no pass over its
    /// voxels), when it is finite and positive in single precision; else 1.
    pub fn texture_scale(&self) -> f32 {
        let scale = self.automatic_reference() as f32;
        if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        }
    }

    /// Whether it is a dose error (Dose Type ERROR).
    pub fn is_error(&self) -> bool {
        self.info.dose_type.is_error()
    }

    /// What its reference falls back on: the maximum of a dose, the largest
    /// difference (either sign) of a dose error.
    pub fn automatic_reference(&self) -> f64 {
        if self.is_error() {
            largest_magnitude((self.minimum as f32, self.maximum as f32))
        } else {
            self.maximum
        }
    }
}

/// What `VolumeRenderer::begin_overlay_upload` reads: the volume, without a
/// copy (the 3D view uploads the very volume of the 2D overlay).
impl Borrow<Volume> for DoseVolume {
    fn borrow(&self) -> &Volume {
        &self.volume
    }
}

pub type DoseVolumeState = OverlayVolumeState<DoseVolume>;
/// The dose volumes of the workspace.
pub type DoseVolumes = OverlayVolumes<DoseVolume>;

/// Builds the dose volume of frames `range` of `stack` (one instance).
pub fn build_dose(
    volume: Volume,
    stack: &ImageStack,
    range: Range<usize>,
) -> Result<DoseVolume, String> {
    let instance = stack
        .frames
        .get(range.start)
        .map(|f| f.instance)
        .ok_or_else(|| tr("dose vide").to_owned())?;
    let (minimum, maximum) = volume.value_range();
    Ok(DoseVolume {
        info: DoseInfo::from_instance(&stack.instances[instance]),
        maximum: f64::from(maximum),
        minimum: f64::from(minimum),
        volume,
    })
}

/// What a viewport needs of the dose of its cell besides the display.
#[derive(Debug, Clone, PartialEq)]
pub struct DoseOverlay {
    /// The volume of the instance shown.
    pub state: DoseVolumeState,
    /// `None` while the plan is being read.
    pub reference: Option<ReferenceDose>,
    /// Every instance of the dose series.
    pub instances: Vec<DoseInfo>,
    /// The plan the instance references, once asked for.
    pub plan: Option<PlanState>,
}

impl DoseOverlay {
    /// Volume and reference, once both are known.
    pub fn ready(&self) -> Option<(Arc<DoseVolume>, ReferenceDose)> {
        Some((self.state.ready()?.clone(), self.reference.clone()?))
    }
}

/// Message of a dose whose frames could not be read.
pub fn unreadable_dose(n: usize) -> String {
    trf("{n} plans de dose illisibles", &[("n", n.to_string())])
}

/// Index of instance `sop` in `stack`.
fn instance_index(stack: &ImageStack, sop: &str) -> Option<usize> {
    stack
        .instances
        .iter()
        .position(|m| m.sop_instance_uid == sop)
}

/// The volume a display shows: its dose series, frames of its instance.
pub fn dose_key(stack: &ImageStack, display: &DoseDisplay) -> Option<OverlayKey> {
    let index = instance_index(stack, &display.instance)?;
    Some(OverlayKey {
        series: display.dose_series.clone(),
        frames: Some(stack.frames_of(index)),
    })
}

/// What the RT Dose module of every instance of a stack says.
pub fn dose_infos(stack: &ImageStack) -> Vec<DoseInfo> {
    stack
        .instances
        .iter()
        .filter(|m| is_rtdose(m))
        .map(DoseInfo::from_instance)
        .collect()
}

/// Where the plan of a dose stands.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanState {
    Loading,
    Ready(Arc<RtPlan>),
    Missing,
    Failed(String),
}

/// The plans referenced by the doses of the workspace, by SOP Instance UID.
#[derive(Clone, Copy)]
pub struct DosePlans {
    plans: RwSignal<HashMap<String, PlanState>>,
}

impl Default for DosePlans {
    fn default() -> Self {
        DosePlans::new()
    }
}

impl DosePlans {
    pub fn new() -> DosePlans {
        DosePlans {
            plans: RwSignal::new(HashMap::new()),
        }
    }

    /// State of plan `sop` (tracked), `None` if never asked for.
    pub fn state(&self, sop: &str) -> Option<PlanState> {
        self.plans.with(|m| m.get(sop).cloned())
    }

    /// Fetches plan `sop` of `study` once: found by QIDO, read whole.
    pub fn request(&self, client: &DicomWebClient, study: &str, sop: &str) {
        if self.plans.with_untracked(|m| m.contains_key(sop)) {
            return;
        }
        let plans = self.plans;
        plans.update(|m| _ = m.insert(sop.to_owned(), PlanState::Loading));
        let (client, study, sop) = (client.clone(), study.to_owned(), sop.to_owned());
        leptos::task::spawn_local(async move {
            let set = |state: PlanState| {
                plans.try_update(|m| _ = m.insert(sop.clone(), state));
            };
            let location = match crate::sr_documents::with_retries(|| {
                client.find_instance(&study, &sop)
            })
            .await
            {
                Ok(Some(location)) => location,
                Ok(None) => return set(PlanState::Missing),
                Err(e) => return set(PlanState::Failed(e.to_string())),
            };
            let bytes = match crate::sr_documents::with_retries(|| {
                client.retrieve_instance(&study, &location.series_uid, &sop)
            })
            .await
            {
                Ok(bytes) => bytes,
                Err(e) => return set(PlanState::Failed(e.to_string())),
            };
            set(match decode_rtplan(&bytes) {
                Ok(plan) => PlanState::Ready(Arc::new(plan)),
                Err(e) => PlanState::Failed(e.to_string()),
            });
        });
    }
}

/// The reference dose of a display: typed, else from the plan (`plan`: the
/// state of the plan the dose references), else the maximum; `None` while
/// the plan is being read.
pub fn resolved_reference(
    display: &DoseDisplay,
    volume: &DoseVolume,
    plan: Option<&PlanState>,
) -> Option<ReferenceDose> {
    let plan = match (&volume.info.referenced_plan, plan) {
        (None, _) => Err(PlanUnavailable::NoReference),
        (Some(_), Some(PlanState::Ready(p))) => Ok(p.as_ref()),
        (Some(_), Some(PlanState::Missing)) => Err(PlanUnavailable::NotFound),
        (Some(_), Some(PlanState::Failed(e))) => Err(PlanUnavailable::Unreadable(e.clone())),
        (Some(_), Some(PlanState::Loading) | None) => {
            display.reference?;
            Err(PlanUnavailable::NotFound)
        }
    };
    Some(reference_dose(
        &volume.info,
        plan,
        volume.automatic_reference(),
        display.reference,
    ))
}

/// What opening a dose series shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoseOpening {
    /// Over this anatomical series, instance `instance`.
    Fuse { base: String, instance: String },
    /// Alone, and why.
    Alone { instance: String, reason: String },
}

/// Opening dose `dose` in a cell: its instance to show (`choose_instance`),
/// overlaid on the series `choose_base` picks (`preferred` first), alone
/// with the reason when none qualifies or the grid cannot be overlaid.
/// `None` when the series holds no RT Dose.
pub fn open_dose(
    dose: &ImageStack,
    candidates: &[BaseCandidate],
    preferred: &[&str],
    own: &[&str],
) -> Option<DoseOpening> {
    let infos = dose_infos(dose);
    let chosen = &infos[choose_instance(&infos)?];
    let instance = chosen.sop_uid.clone();
    let alone = |reason: String| {
        Some(DoseOpening::Alone {
            instance: instance.clone(),
            reason,
        })
    };
    if let Some(problem) = chosen.grid_problem() {
        return alone(trf(
            "Dose affichée seule : {e}",
            &[("e", problem.to_string())],
        ));
    }
    let index = instance_index(dose, &instance)?;
    if let Err(e) = Volume::validate_frames(dose, dose.frames_of(index), OVERLAY_BUDGET_BYTES) {
        return alone(trf("Dose affichée seule : {e}", &[("e", e.to_string())]));
    }
    match choose_base_own_study_first(dose, candidates, preferred, own) {
        Ok(base) => Some(DoseOpening::Fuse { base, instance }),
        Err(NoBase::NoFrameOfReference) => {
            alone(tr("La dose n'a pas de repère patient : dose affichée seule").into())
        }
        Err(NoBase::NoCandidate) => alone(
            tr("Aucune série anatomique dans le repère de la dose : dose affichée seule").into(),
        ),
    }
}

/// Dose series (of `doses`) a cell showing `base` can overlay: same frame
/// of reference, overlapping it.
pub fn doses_for<'a>(base: &ImageStack, doses: &[(&'a str, &ImageStack)]) -> Vec<&'a str> {
    let frame = base
        .instances
        .first()
        .and_then(|m| m.frame_of_reference_uid.as_deref())
        .filter(|f| !f.trim().is_empty());
    let Some(frame) = frame else {
        return Vec::new();
    };
    doses
        .iter()
        .filter(|(_, dose)| {
            dose.instances
                .first()
                .and_then(|m| m.frame_of_reference_uid.as_deref())
                == Some(frame)
                && overlap_mm(dose, base) > 0.0
        })
        .map(|(uid, _)| *uid)
        .collect()
}

/// A dose for `data-*` attributes: 2 decimals, never « -0.00 ».
pub fn dose_attr(v: f64) -> String {
    crate::fusion::scale_attr(v)
}

/// Differences hidden in the wash of a dose error, in Gy (`|error| ≤` it);
/// `None` for a dose (hidden below the window's lower bound instead).
pub fn wash_band_gy(display: &DoseDisplay, reference: f64) -> Option<f64> {
    display
        .error
        .then(|| (reference * display.band_pct / 100.0).max(0.0))
}

/// Window of the wash in Gy.
pub fn wash_window_gy(display: &DoseDisplay, reference: f64) -> (f64, f64) {
    dose_window(reference, display.window())
}

/// A dose `value` (in the file's unit) in `unit`: the dose times its
/// factor, or its share of `reference` in % (`None` without a reference).
pub fn shown_of_dose(value: f64, unit: DoseUnitChoice, reference: Option<f64>) -> Option<f64> {
    match unit.factor() {
        Some(f) => Some(value * f),
        None => reference.filter(|r| *r > 0.0).map(|r| value * 100.0 / r),
    }
}

/// A value typed in `unit` as a share of `reference` in % (`None` without
/// a reference when it is a dose).
pub fn percent_of_shown(value: f64, unit: DoseUnitChoice, reference: f64) -> Option<f64> {
    match unit.factor() {
        None => Some(value),
        Some(f) if reference > 0.0 => Some(value / f * 100.0 / reference),
        Some(_) => None,
    }
}

/// Window of the wash in the unit shown.
pub fn wash_window_shown(
    display: &DoseDisplay,
    unit: DoseUnitChoice,
    reference: f64,
) -> (f64, f64) {
    match unit.factor() {
        Some(f) => {
            let (lo, hi) = wash_window_gy(display, reference);
            (lo * f, hi * f)
        }
        None => display.window(),
    }
}

/// Window in % of a window typed in the unit shown.
pub fn window_pct_from_shown(
    window: (f64, f64),
    unit: DoseUnitChoice,
    reference: f64,
) -> Option<(f64, f64)> {
    let pct = (
        percent_of_shown(window.0, unit, reference)?,
        percent_of_shown(window.1, unit, reference)?,
    );
    (pct.0.is_finite() && pct.1.is_finite() && pct.1 > pct.0).then_some(pct)
}

/// The wash window after a W/L drag of `delta` CSS pixels, in %.
pub fn wash_window_after_drag(display: &DoseDisplay, delta: (f64, f64)) -> (f64, f64) {
    window_after_drag(display.window(), delta)
}

/// Unit label of the scales: « Gy », « mGy », « % » or the dose's own
/// unit; « Δ » before it for a dose error.
pub fn unit_label(display: &DoseDisplay, info: &DoseInfo) -> String {
    let unit = match display.unit {
        DoseUnitChoice::Percent => "%".into(),
        u => u.dose_label(&info.units),
    };
    // A difference of doses: « Δ Gy », « Δ % ».
    if info.dose_type.is_error() {
        format!("Δ {unit}")
    } else {
        unit
    }
}

/// The lines a display draws as `(percent, dose)`, highest first: its
/// visible levels (`visible_thresholds`), each on both sides (`+p`, then
/// `−p` below every positive one) for a dose error.
pub fn display_thresholds(display: &DoseDisplay, reference: f64) -> Vec<(f64, f64)> {
    let shown = visible_thresholds(&display.levels, reference);
    if !display.error {
        return shown;
    }
    let below: Vec<(f64, f64)> = shown.iter().rev().map(|&(p, v)| (-p, -v)).collect();
    shown.into_iter().chain(below).collect()
}

/// Colour of a drawn line of `percent` (signed for a dose error).
pub fn line_color(display: &DoseDisplay, percent: f64) -> [u8; 3] {
    if display.error {
        error_color(percent)
    } else {
        isodose_color(percent)
    }
}

/// Visible levels as `(percent, dose)`, highest first, without duplicates.
pub fn visible_thresholds(levels: &[IsodoseLevel], reference: f64) -> Vec<(f64, f64)> {
    let mut list: Vec<f64> = levels
        .iter()
        .filter(|l| l.visible && l.percent.is_finite() && l.percent > 0.0)
        .map(|l| l.percent)
        .collect();
    list.sort_by(|a, b| b.total_cmp(a));
    list.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    list.into_iter()
        .map(|p| (p, reference * p / 100.0))
        .collect()
}

/// A percentage as typed and shown: no decimals when whole.
pub fn format_percent(p: f64) -> String {
    if (p - p.round()).abs() < 1e-9 {
        format!("{p:.0}")
    } else {
        format!("{p:.1}")
    }
}

/// « 95 % · 57.00 Gy » (unit %) or « 57.00 Gy · 95 % » (unit Gy, the
/// same in mGy) for a dose in `units`.
pub fn level_label(
    percent: f64,
    reference: f64,
    unit: DoseUnitChoice,
    units: &DoseUnits,
) -> String {
    let unit = unit.for_units(units);
    let pct = format!("{} %", format_percent(percent));
    let dose = format!(
        "{:.2} {}",
        reference * percent / 100.0 * unit.dose_factor(),
        unit.dose_label(units)
    );
    match unit {
        DoseUnitChoice::Percent => format!("{pct} · {dose}"),
        DoseUnitChoice::Gy | DoseUnitChoice::MilliGy => format!("{dose} · {pct}"),
    }
}

/// The label of a line of a display: `level_label`, signed for a dose
/// error (« +0.75 Gy · +50 % », « −0.75 Gy · −50 % »).
pub fn display_level_label(
    display: &DoseDisplay,
    percent: f64,
    reference: f64,
    units: &DoseUnits,
) -> String {
    if !display.error {
        return level_label(percent, reference, display.unit, units);
    }
    let unit = display.shown_unit(Some(units));
    let pct = format!("{} %", signed(&format_percent(percent.abs()), percent));
    let value = reference * percent / 100.0 * unit.dose_factor();
    let dose = format!(
        "{} {}",
        signed(&format!("{:.2}", value.abs()), value),
        unit.dose_label(units)
    );
    match unit {
        DoseUnitChoice::Percent => format!("{pct} · {dose}"),
        DoseUnitChoice::Gy | DoseUnitChoice::MilliGy => format!("{dose} · {pct}"),
    }
}

/// `magnitude` with the sign of `value`: « + » above 0, « − » below.
fn signed(magnitude: &str, value: f64) -> String {
    if value > 0.0 {
        format!("+{magnitude}")
    } else if value < 0.0 {
        format!("−{magnitude}")
    } else {
        magnitude.to_owned()
    }
}

/// The short label written on an isodose line, in the display's unit:
/// « 95 % », « 57.0 Gy », « 750.0 mGy » (2 decimals under 10), signed for
/// a dose error (« +50 % », « −0.75 Gy »).
pub fn line_label(
    display: &DoseDisplay,
    percent: f64,
    reference: f64,
    units: &DoseUnits,
) -> String {
    let sign = |text: String, value: f64| {
        if display.error {
            signed(&text, value)
        } else {
            text
        }
    };
    let unit = display.shown_unit(Some(units));
    match unit {
        DoseUnitChoice::Percent => sign(format!("{} %", format_percent(percent.abs())), percent),
        DoseUnitChoice::Gy | DoseUnitChoice::MilliGy => {
            let value = reference * percent / 100.0 * unit.dose_factor();
            let magnitude = value.abs();
            let text = if magnitude >= 10.0 {
                format!("{magnitude:.1}")
            } else {
                format!("{magnitude:.2}")
            };
            sign(format!("{text} {}", unit.dose_label(units)), value)
        }
    }
}

/// A dose error value as shown: 2 decimals, signed (« +0.52 », « −1.10 »).
pub fn format_signed(v: f64) -> String {
    signed(
        &format!("{:.2}", v.abs()),
        if v.abs() < 0.005 { 0.0 } else { v },
    )
}

/// A share of a dose error's reference: 1 decimal, signed (« −30.0 »).
pub fn format_signed_percent(p: f64) -> String {
    signed(
        &format_percent_1(p.abs()),
        if p.abs() < 0.05 { 0.0 } else { p },
    )
}

/// Adds a level (in %); `false` when it is not a dose level, already there,
/// or there are `MAX_LEVELS` already.
pub fn add_level(levels: &mut Vec<IsodoseLevel>, percent: f64) -> bool {
    if !(percent.is_finite() && percent > 0.0)
        || levels.len() >= MAX_LEVELS
        || levels.iter().any(|l| (l.percent - percent).abs() < 1e-9)
    {
        return false;
    }
    levels.push(IsodoseLevel {
        percent,
        visible: true,
    });
    levels.sort_by(|a, b| b.percent.total_cmp(&a.percent));
    true
}

/// Sets level `index` from a value typed in the unit shown; `false` when
/// the value is not a dose level.
pub fn set_level_from_input(
    levels: &mut [IsodoseLevel],
    index: usize,
    value: f64,
    unit: DoseUnitChoice,
    reference: f64,
) -> bool {
    let Some(percent) = percent_of_shown(value, unit, reference) else {
        return false;
    };
    match levels.get_mut(index) {
        Some(level) if percent.is_finite() && percent > 0.0 => {
            level.percent = percent;
            true
        }
        _ => false,
    }
}

/// Where the reference dose comes from, for the menu and the legend.
pub fn source_text(source: &ReferenceSource) -> String {
    match source {
        ReferenceSource::User => tr("saisie").to_owned(),
        ReferenceSource::Prescription {
            plan_label,
            per_fraction: false,
        } => trf("prescription du plan « {p} »", &[("p", plan_label.clone())]),
        ReferenceSource::Prescription {
            plan_label,
            per_fraction: true,
        } => trf(
            "prescription par fraction du plan « {p} »",
            &[("p", plan_label.clone())],
        ),
        // A dose error's 100 % is its largest difference, not a dose.
        ReferenceSource::Maximum(MaximumWhy::DoseError) => {
            tr("plus grand écart de la carte, en valeur absolue").to_owned()
        }
        ReferenceSource::Maximum(why) => {
            trf("maximum de la dose ({w})", &[("w", maximum_why_text(why))])
        }
    }
}

/// Why the maximum is the reference.
pub fn maximum_why_text(why: &MaximumWhy) -> String {
    match why {
        MaximumWhy::NoPlanReference => tr("la dose ne cite pas de plan").to_owned(),
        MaximumWhy::PlanNotFound => tr("plan introuvable").to_owned(),
        MaximumWhy::PlanUnreadable(e) => trf("plan illisible : {e}", &[("e", e.clone())]),
        MaximumWhy::NoPrescription => tr("le plan ne donne pas de prescription").to_owned(),
        MaximumWhy::Summation(s) if s == "BEAM" => tr("dose d'un faisceau").to_owned(),
        MaximumWhy::Summation(s) => trf("sommation {s}", &[("s", s.clone())]),
        MaximumWhy::FractionsUnknown => tr("nombre de fractions inconnu").to_owned(),
        MaximumWhy::NotAbsolute => tr("dose relative").to_owned(),
        MaximumWhy::DoseError => tr("plus grand écart de la carte, en valeur absolue").to_owned(),
        MaximumWhy::PlanMismatch => tr("plan d'une autre dose").to_owned(),
    }
}

/// Name of a dose summation.
pub fn summation_text(s: &DoseSummation) -> String {
    match s {
        DoseSummation::Plan => tr("plan").to_owned(),
        DoseSummation::MultiPlan => tr("plusieurs plans").to_owned(),
        DoseSummation::Fraction => tr("fraction").to_owned(),
        DoseSummation::Beam => tr("faisceau").to_owned(),
        DoseSummation::Brachy => tr("curiethérapie").to_owned(),
        DoseSummation::ControlPoint => tr("point de contrôle").to_owned(),
        DoseSummation::Other(v) => v.clone(),
    }
}

/// Label of an instance in the selector: summation, beams, unit (`Gy`,
/// `rel.`), type unless physical (`effective`, `écart`), comment: two
/// instances of one series that differ only by unit or type stay apart.
pub fn instance_label(info: &DoseInfo) -> String {
    let mut label = summation_text(&info.summation);
    if !info.referenced_beams.is_empty() {
        let beams: Vec<String> = info.referenced_beams.iter().map(i32::to_string).collect();
        label.push_str(&format!(" {}", beams.join(", ")));
    }
    if !matches!(&info.units, DoseUnits::Other(v) if v.is_empty()) {
        label.push_str(&format!(" · {}", info.units.label()));
    }
    let kind = match &info.dose_type {
        DoseType::Physical => None,
        DoseType::Effective => Some(tr("effective").to_owned()),
        DoseType::Error => Some(tr("écart").to_owned()),
        DoseType::Other(v) => (!v.is_empty()).then(|| v.clone()),
    };
    if let Some(kind) = kind {
        label.push_str(&format!(" · {kind}"));
    }
    if !info.comment.is_empty() {
        label.push_str(&format!(" · {}", info.comment));
    }
    label
}

/// What a measurement says of the dose under it: the probe's dose and its
/// share of the reference, or a region's maximum and mean (for a dose
/// error, `error`: signed, with the region's minimum too).
pub fn dose_measure_suffix(
    stats: Option<&VolumeStats>,
    probe: Option<f64>,
    reference: Option<f64>,
    unit: &str,
    error: bool,
) -> String {
    if error {
        if let Some(s) = stats {
            return trf(
                "Écart min {a} {u} · max {b} {u} · moy {c} {u}",
                &[
                    ("a", format_signed(s.min)),
                    ("b", format_signed(s.max)),
                    ("c", format_signed(s.mean)),
                    ("u", unit.to_owned()),
                ],
            );
        }
        return match (probe, reference.filter(|r| *r > 0.0)) {
            (Some(v), Some(r)) => format!(
                "{} {} {unit} ({} %)",
                tr("Écart"),
                format_signed(v),
                format_signed_percent(v * 100.0 / r)
            ),
            (Some(v), None) => format!("{} {} {unit}", tr("Écart"), format_signed(v)),
            _ => String::new(),
        };
    }
    if let Some(s) = stats {
        return trf(
            "Dmax {max} {u} · Dmoy {mean} {u}",
            &[
                ("max", format!("{:.2}", s.max)),
                ("mean", format!("{:.2}", s.mean)),
                ("u", unit.to_owned()),
            ],
        );
    }
    match (probe, reference.filter(|r| *r > 0.0)) {
        (Some(v), Some(r)) => format!(
            "{} {v:.2} {unit} ({} %)",
            tr("Dose"),
            format_percent_1(v * 100.0 / r)
        ),
        (Some(v), None) => format!("{} {v:.2} {unit}", tr("Dose")),
        _ => String::new(),
    }
}

/// A percentage with one decimal.
pub fn format_percent_1(p: f64) -> String {
    format!("{p:.1}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::study::InstanceMeta;
    use serde_json::json;

    #[test]
    fn instance_labels_tell_the_unit_and_the_type() {
        let label = |mut fields: serde_json::Value| {
            fields["0020000D"] = json!({"vr": "UI", "Value": ["1"]});
            fields["0020000E"] = json!({"vr": "UI", "Value": ["dose"]});
            let raw = DicomJson::from_value(fields).unwrap();
            instance_label(&DoseInfo::from_instance(
                &InstanceMeta::from_json(&raw).unwrap(),
            ))
        };
        let base = |units: &str, kind: &str| {
            json!({
                "00080018": {"vr": "UI", "Value": ["1.2.3"]},
                "30040002": {"vr": "CS", "Value": [units]},
                "30040004": {"vr": "CS", "Value": [kind]},
                "3004000A": {"vr": "CS", "Value": ["PLAN"]}
            })
        };
        let plan = tr("plan");
        assert_eq!(label(base("GY", "PHYSICAL")), format!("{plan} · Gy"));
        assert_eq!(
            label(base("RELATIVE", "PHYSICAL")),
            format!("{plan} · rel.")
        );
        assert_eq!(
            label(base("GY", "ERROR")),
            format!("{plan} · Gy · {}", tr("écart"))
        );
        assert_eq!(
            label(base("RELATIVE", "EFFECTIVE")),
            format!("{plan} · rel. · {}", tr("effective"))
        );
        // No unit nor type stated: nothing added.
        assert_eq!(
            label(json!({
                "00080018": {"vr": "UI", "Value": ["1.2.3"]},
                "3004000A": {"vr": "CS", "Value": ["PLAN"]},
                "30040006": {"vr": "LO", "Value": ["Somme"]}
            })),
            format!("{plan} · Somme")
        );
    }

    #[test]
    fn line_labels_follow_the_unit_and_the_sign() {
        let mut d = DoseDisplay::alone("dose", "sop");
        assert!(d.labels);
        assert_eq!(line_label(&d, 95.0, 60.0, &DoseUnits::Gy), "57.0 Gy");
        assert_eq!(line_label(&d, 10.0, 60.0, &DoseUnits::Gy), "6.00 Gy");
        d.unit = DoseUnitChoice::Percent;
        assert_eq!(line_label(&d, 95.0, 60.0, &DoseUnits::Gy), "95 %");
        assert_eq!(line_label(&d, 2.5, 60.0, &DoseUnits::Gy), "2.5 %");
        d.error = true;
        assert_eq!(line_label(&d, 50.0, 1.5, &DoseUnits::Gy), "+50 %");
        assert_eq!(line_label(&d, -50.0, 1.5, &DoseUnits::Gy), "−50 %");
        d.unit = DoseUnitChoice::Gy;
        assert_eq!(line_label(&d, -50.0, 1.5, &DoseUnits::Gy), "−0.75 Gy");
        assert_eq!(line_label(&d, 50.0, 1.5, &DoseUnits::Gy), "+0.75 Gy");
        d.unit = DoseUnitChoice::MilliGy;
        assert_eq!(line_label(&d, -50.0, 1.5, &DoseUnits::Gy), "−750.0 mGy");
        assert_eq!(line_label(&d, 0.5, 1.5, &DoseUnits::Gy), "+7.50 mGy");
        // A relative dose is never written in mGy.
        assert_eq!(
            line_label(&d, 50.0, 1.5, &DoseUnits::Relative),
            "+0.75 rel."
        );
    }

    #[test]
    fn rebased_keeps_the_settings_on_the_new_base() {
        let mut d = DoseDisplay::alone("dose", "sop");
        d.style = DoseStyle::Lines;
        d.opacity = 0.2;
        d.visible = false;
        let r = d.rebased("mpr:Sagittal:t2");
        assert_eq!(r.mode, DoseMode::Fusion);
        assert_eq!(r.base.as_deref(), Some("t2"));
        assert_eq!(
            (r.style, r.opacity, r.visible),
            (DoseStyle::Lines, 0.2, false)
        );
        assert!(keeps_dose(&r, "t2"));
        assert!(!keeps_dose(&r, "t1"));
    }

    /// A dose series of instances `(sop, summation)`, 40 frames 3 mm apart
    /// from z = 4, in frame of reference `frame`.
    fn dose_stack(instances: &[(&str, &str)], frame: &str) -> ImageStack {
        dose_stack_with(instances, frame, json!({}))
    }

    /// As `dose_stack`, with `extra` attributes on every instance.
    fn dose_stack_with(
        instances: &[(&str, &str)],
        frame: &str,
        extra: serde_json::Value,
    ) -> ImageStack {
        let offsets: Vec<f64> = (0..40).map(|k| 3.0 * f64::from(k)).collect();
        ImageStack::from_series(
            instances
                .iter()
                .enumerate()
                .map(|(i, (sop, summation))| {
                    let mut v = json!({
                            "0020000D": {"vr": "UI", "Value": ["1"]},
                            "0020000E": {"vr": "UI", "Value": ["dose"]},
                            "00080018": {"vr": "UI", "Value": [sop]},
                            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.481.2"]},
                            "00080060": {"vr": "CS", "Value": ["RTDOSE"]},
                            "00200013": {"vr": "IS", "Value": [i + 1]},
                            "00200052": {"vr": "UI", "Value": [frame]},
                            "00280008": {"vr": "IS", "Value": [40]},
                            "00280009": {"vr": "AT", "Value": ["3004000C"]},
                            "3004000C": {"vr": "DS", "Value": offsets},
                            "3004000A": {"vr": "CS", "Value": [summation]},
                            "30040002": {"vr": "CS", "Value": ["GY"]},
                            "00280010": {"vr": "US", "Value": [8]},
                            "00280011": {"vr": "US", "Value": [8]},
                            "00280100": {"vr": "US", "Value": [32]},
                            "00200032": {"vr": "DS", "Value": [-10.5, -10.5, 4.0]},
                            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                            "00280030": {"vr": "DS", "Value": [3.0, 3.0]}
                    });
                    for (key, value) in extra.as_object().unwrap() {
                        v[key] = value.clone();
                    }
                    InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
                })
                .collect(),
        )
    }

    /// An axial series of 64 slices 2 mm apart from z = 0.
    fn ct(uid: &str, frame: &str) -> ImageStack {
        ImageStack::from_series(
            (0..64)
                .map(|k| {
                    InstanceMeta::from_json(
                        &DicomJson::from_value(json!({
                            "0020000D": {"vr": "UI", "Value": ["1"]},
                            "0020000E": {"vr": "UI", "Value": [uid]},
                            "00080018": {"vr": "UI", "Value": [format!("{uid}.{k}")]},
                            "00200052": {"vr": "UI", "Value": [frame]},
                            "00280010": {"vr": "US", "Value": [16]},
                            "00280011": {"vr": "US", "Value": [16]},
                            "00280100": {"vr": "US", "Value": [16]},
                            "00200032": {"vr": "DS", "Value": [-8.0, -8.0, 2.0 * f64::from(k)]},
                            "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                            "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                        }))
                        .unwrap(),
                    )
                    .unwrap()
                })
                .collect(),
        )
    }

    fn candidate<'a>(uid: &'a str, modality: &'a str, stack: &'a ImageStack) -> BaseCandidate<'a> {
        BaseCandidate {
            series_uid: uid,
            modality,
            series_number: None,
            stack,
        }
    }

    #[test]
    fn opening_a_dose_fuses_onto_the_shown_ct() {
        let dose = dose_stack(&[("beam", "BEAM"), ("plan", "PLAN")], "F");
        let (a, b) = (ct("a", "F"), ct("b", "F"));
        let list = [candidate("a", "CT", &a), candidate("b", "MR", &b)];
        assert_eq!(
            open_dose(&dose, &list, &[], &[]),
            Some(DoseOpening::Fuse {
                base: "a".into(),
                instance: "plan".into()
            })
        );
        assert_eq!(
            open_dose(&dose, &list, &["b"], &[]),
            Some(DoseOpening::Fuse {
                base: "b".into(),
                instance: "plan".into()
            })
        );
    }

    #[test]
    fn opening_a_dose_prefers_the_series_of_a_loaded_rtstruct() {
        let dose = dose_stack(&[("plan", "PLAN")], "F");
        let (a, b) = (ct("a", "F"), ct("b", "F"));
        let list = [candidate("a", "CT", &a), candidate("b", "CT", &b)];
        // The cell shows another frame's series; the structure set's comes next.
        assert_eq!(
            open_dose(&dose, &list, &["elsewhere", "b"], &[]),
            Some(DoseOpening::Fuse {
                base: "b".into(),
                instance: "plan".into()
            })
        );
    }

    #[test]
    fn opening_a_dose_without_base_opens_it_alone() {
        let dose = dose_stack(&[("plan", "PLAN")], "F");
        let other = ct("a", "G");
        let opening = open_dose(&dose, &[candidate("a", "CT", &other)], &[], &[]).unwrap();
        assert!(matches!(opening, DoseOpening::Alone { ref instance, .. } if instance == "plan"));
        assert!(open_dose(&ct("x", "F"), &[], &[], &[]).is_none());
    }

    #[test]
    fn a_dose_with_an_irregular_grid_opens_alone_with_the_reason() {
        let mut offsets: Vec<f64> = (0..40).map(|k| 3.0 * f64::from(k)).collect();
        offsets[39] = 200.0;
        let dose = dose_stack_with(
            &[("plan", "PLAN")],
            "F",
            json!({"3004000C": {"vr": "DS", "Value": offsets}}),
        );
        let ct = ct("a", "F");
        match open_dose(&dose, &[candidate("a", "CT", &ct)], &[], &[]) {
            Some(DoseOpening::Alone { reason, .. }) => {
                assert!(reason.contains("irrégulière"), "{reason}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn assign_keeps_the_dose_display_for_its_base_and_mpr_planes() {
        let d = DoseDisplay::fusion("dose", "plan", "ct");
        assert!(keeps_dose(&d, "ct"));
        assert!(keeps_dose(&d, "mpr:coronal:ct"));
        assert!(keeps_dose(&d, "dose"));
        assert!(!keeps_dose(&d, "other"));
    }

    #[test]
    fn dose_key_covers_the_chosen_instance_only() {
        let dose = dose_stack(&[("beam", "BEAM"), ("plan", "PLAN")], "F");
        let d = DoseDisplay::fusion("dose", "plan", "ct");
        assert_eq!(
            dose_key(&dose, &d),
            Some(OverlayKey {
                series: "dose".into(),
                frames: Some(40..80)
            })
        );
        let missing = DoseDisplay::fusion("dose", "gone", "ct");
        assert_eq!(dose_key(&dose, &missing), None);
    }

    fn volume_of(stack: &ImageStack, sop: &str) -> DoseVolume {
        let index = instance_index(stack, sop).unwrap();
        let range = stack.frames_of(index);
        let frames: Vec<Vec<f32>> = range.clone().map(|_| vec![64.94; 64]).collect();
        let mut builder =
            oxideviewer_core::volume::VolumeBuilder::for_frames(stack, range.clone(), 1 << 24)
                .unwrap();
        for (k, f) in frames.iter().enumerate() {
            builder.insert(k, f);
        }
        build_dose(builder.finish().unwrap(), stack, range).unwrap()
    }

    #[test]
    fn reference_waits_for_the_plan_then_uses_it() {
        let mut raw_plan = RtPlan {
            sop_uid: "1.2.9.1".into(),
            label: "Plan fantôme".into(),
            ..RtPlan::default()
        };
        raw_plan
            .dose_references
            .push(oxideviewer_core::rtplan::DoseReference {
                kind: "TARGET".into(),
                target_prescription_dose: Some(60.0),
                ..Default::default()
            });
        let stack = dose_stack_with(
            &[("plan", "PLAN")],
            "F",
            json!({"300C0002": {"vr": "SQ", "Value": [{"00081155": {"vr": "UI", "Value": ["1.2.9.1"]}}]}}),
        );
        let v = volume_of(&stack, "plan");
        let d = DoseDisplay::fusion("dose", "plan", "ct");
        assert_eq!(resolved_reference(&d, &v, None), None);
        assert_eq!(resolved_reference(&d, &v, Some(&PlanState::Loading)), None);
        let r = resolved_reference(&d, &v, Some(&PlanState::Ready(Arc::new(raw_plan)))).unwrap();
        assert_eq!((r.gy, r.source.key()), (60.0, "prescription"));
        let r = resolved_reference(&d, &v, Some(&PlanState::Missing)).unwrap();
        assert_eq!(r.source.key(), "maximum");
        assert!((r.gy - 64.94).abs() < 1e-4);
        let typed = DoseDisplay {
            reference: Some(50.0),
            ..d
        };
        assert_eq!(resolved_reference(&typed, &v, None).unwrap().gy, 50.0);
    }

    #[test]
    fn dose_texture_scale() {
        let stack = dose_stack(&[("plan", "PLAN")], "F");
        let mut v = volume_of(&stack, "plan");
        // The maximum the volume was built with, read without a pass.
        assert!((v.texture_scale() - 64.94).abs() < 1e-4);
        v.maximum = 66.0;
        assert_eq!(v.texture_scale(), 66.0);
        for unusable in [0.0, -3.0, f64::NAN, f64::INFINITY, 1e300] {
            v.maximum = unusable;
            assert_eq!(v.texture_scale(), 1.0, "{unusable}");
        }
        // What `begin_overlay_upload` reads: the very volume.
        let borrowed: &Volume = std::borrow::Borrow::borrow(&v);
        assert!(std::ptr::eq(borrowed, &v.volume));
    }

    #[test]
    fn thresholds_skip_hidden_and_duplicate_levels() {
        let mut levels = levels(&[95.0, 107.0, 95.0, 50.0]);
        levels[3].visible = false;
        assert_eq!(
            visible_thresholds(&levels, 60.0),
            vec![(107.0, 64.2), (95.0, 57.0)]
        );
    }

    #[test]
    fn labels_follow_the_unit() {
        assert_eq!(
            level_label(95.0, 60.0, DoseUnitChoice::Percent, &DoseUnits::Gy),
            "95 % · 57.00 Gy"
        );
        assert_eq!(
            level_label(95.0, 60.0, DoseUnitChoice::Gy, &DoseUnits::Gy),
            "57.00 Gy · 95 %"
        );
        assert_eq!(
            level_label(95.0, 0.06, DoseUnitChoice::MilliGy, &DoseUnits::Gy),
            "57.00 mGy · 95 %"
        );
        assert_eq!(
            level_label(95.0, 60.0, DoseUnitChoice::MilliGy, &DoseUnits::Relative),
            "57.00 rel. · 95 %"
        );
        assert_eq!(format_percent(52.5), "52.5");
    }

    #[test]
    fn toggling_the_style_keeps_the_settings() {
        let mut d = DoseDisplay::fusion("dose", "plan", "ct");
        d.window_pct = Some((50.0, 110.0));
        toggle_style(&mut d);
        assert_eq!(d.style, DoseStyle::Lines);
        assert_eq!(d.window_pct, Some((50.0, 110.0)));
        toggle_style(&mut d);
        assert_eq!(d.style, DoseStyle::Wash);
    }

    #[test]
    fn doses_for_lists_same_frame_doses_only() {
        let base = ct("ct", "F");
        let (same, other) = (
            dose_stack(&[("a", "PLAN")], "F"),
            dose_stack(&[("b", "PLAN")], "G"),
        );
        assert_eq!(
            doses_for(&base, &[("same", &same), ("other", &other)]),
            vec!["same"]
        );
    }

    #[test]
    fn every_reference_source_has_a_text() {
        // The messages checked are the French source texts.
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        let sources = [
            ReferenceSource::User,
            ReferenceSource::Prescription {
                plan_label: "P".into(),
                per_fraction: false,
            },
            ReferenceSource::Prescription {
                plan_label: "P".into(),
                per_fraction: true,
            },
            ReferenceSource::Maximum(MaximumWhy::NoPlanReference),
            ReferenceSource::Maximum(MaximumWhy::PlanNotFound),
            ReferenceSource::Maximum(MaximumWhy::PlanUnreadable("x".into())),
            ReferenceSource::Maximum(MaximumWhy::NoPrescription),
            ReferenceSource::Maximum(MaximumWhy::Summation("BEAM".into())),
            ReferenceSource::Maximum(MaximumWhy::Summation("BRACHY".into())),
            ReferenceSource::Maximum(MaximumWhy::FractionsUnknown),
            ReferenceSource::Maximum(MaximumWhy::NotAbsolute),
            ReferenceSource::Maximum(MaximumWhy::DoseError),
            ReferenceSource::Maximum(MaximumWhy::PlanMismatch),
        ];
        for s in &sources {
            assert!(!source_text(s).is_empty());
        }
        assert!(source_text(&sources[7]).contains("faisceau"));
        assert!(source_text(&sources[4]).contains("plan introuvable"));
    }

    #[test]
    fn levels_are_capped_at_twelve() {
        let mut list = levels(&PRESET_STANDARD);
        assert!(!add_level(&mut list, 95.0));
        assert!(!add_level(&mut list, -3.0));
        assert!(add_level(&mut list, 5.0));
        assert_eq!(list.last().unwrap().percent, 5.0);
        for p in [1.0, 2.0, 3.0] {
            assert!(add_level(&mut list, p));
        }
        assert_eq!(list.len(), MAX_LEVELS);
        assert!(!add_level(&mut list, 4.0));
    }

    #[test]
    fn gray_input_becomes_a_percentage() {
        let mut list = levels(&PRESET_STANDARD);
        assert!(set_level_from_input(
            &mut list,
            0,
            36.0,
            DoseUnitChoice::Gy,
            60.0
        ));
        assert!((list[0].percent - 60.0).abs() < 1e-12);
        assert!(set_level_from_input(
            &mut list,
            1,
            99.0,
            DoseUnitChoice::Percent,
            60.0
        ));
        assert_eq!(list[1].percent, 99.0);
        assert!(!set_level_from_input(
            &mut list,
            1,
            0.0,
            DoseUnitChoice::Percent,
            60.0
        ));
        assert!(!set_level_from_input(
            &mut list,
            99,
            50.0,
            DoseUnitChoice::Percent,
            60.0
        ));
        let (lo, hi) = window_pct_from_shown((30.0, 66.0), DoseUnitChoice::Gy, 60.0).unwrap();
        assert!((lo - 50.0).abs() < 1e-9 && (hi - 110.0).abs() < 1e-9);
        assert_eq!(
            window_pct_from_shown((66.0, 30.0), DoseUnitChoice::Gy, 60.0),
            None
        );
        // Milligray: 36 000 mGy of 60 Gy is 60 %.
        assert!(set_level_from_input(
            &mut list,
            2,
            36_000.0,
            DoseUnitChoice::MilliGy,
            60.0
        ));
        assert!((list[2].percent - 60.0).abs() < 1e-9);
        let (lo, hi) =
            window_pct_from_shown((30_000.0, 66_000.0), DoseUnitChoice::MilliGy, 60.0).unwrap();
        assert!((lo - 50.0).abs() < 1e-9 && (hi - 110.0).abs() < 1e-9);
        let d = DoseDisplay {
            window_pct: Some((50.0, 110.0)),
            ..DoseDisplay::fusion("dose", "plan", "ct")
        };
        let (lo, hi) = wash_window_shown(&d, DoseUnitChoice::MilliGy, 60.0);
        assert!((lo - 30_000.0).abs() < 1e-6 && (hi - 66_000.0).abs() < 1e-6);
        assert_eq!(
            shown_of_dose(0.5, DoseUnitChoice::MilliGy, None),
            Some(500.0)
        );
        assert_eq!(
            shown_of_dose(30.0, DoseUnitChoice::Percent, Some(60.0)),
            Some(50.0)
        );
        assert_eq!(shown_of_dose(30.0, DoseUnitChoice::Percent, None), None);
    }

    #[test]
    fn the_unit_follows_the_largest_dose_until_chosen() {
        assert_eq!(
            automatic_unit(0.85, &DoseUnits::Gy),
            DoseUnitChoice::MilliGy
        );
        assert_eq!(automatic_unit(1.0, &DoseUnits::Gy), DoseUnitChoice::Gy);
        assert_eq!(automatic_unit(66.0, &DoseUnits::Gy), DoseUnitChoice::Gy);
        assert_eq!(automatic_unit(0.0, &DoseUnits::Gy), DoseUnitChoice::Gy);
        assert_eq!(
            automatic_unit(0.5, &DoseUnits::Relative),
            DoseUnitChoice::Gy
        );
        let mut d = DoseDisplay::alone("dose", "sop");
        assert!(d.unit_auto);
        assert!(fit_unit(&mut d, 0.02, &DoseUnits::Gy));
        assert_eq!(d.unit, DoseUnitChoice::MilliGy);
        assert!(!fit_unit(&mut d, 0.02, &DoseUnits::Gy));
        assert!(fit_unit(&mut d, 60.0, &DoseUnits::Gy));
        assert_eq!(d.unit, DoseUnitChoice::Gy);
        // Chosen by the user: kept.
        d.unit = DoseUnitChoice::Percent;
        d.unit_auto = false;
        assert!(!fit_unit(&mut d, 0.02, &DoseUnits::Gy));
        assert_eq!(d.unit, DoseUnitChoice::Percent);
    }

    #[test]
    fn milligray_only_for_a_dose_in_gray() {
        for u in [
            DoseUnitChoice::Gy,
            DoseUnitChoice::MilliGy,
            DoseUnitChoice::Percent,
        ] {
            assert_eq!(DoseUnitChoice::from_key(u.key()), Some(u));
        }
        assert_eq!(
            DoseUnitChoice::MilliGy.for_units(&DoseUnits::Relative),
            DoseUnitChoice::Gy
        );
        assert_eq!(DoseUnitChoice::MilliGy.dose_label(&DoseUnits::Gy), "mGy");
        assert_eq!(
            DoseUnitChoice::MilliGy.dose_label(&DoseUnits::Relative),
            "rel."
        );
        assert_eq!(DoseUnitChoice::Percent.dose_label(&DoseUnits::Gy), "Gy");
    }

    #[test]
    fn drag_keeps_upper_above_lower() {
        let d = DoseDisplay::fusion("dose", "plan", "ct");
        for delta in [(0.0, 0.0), (-5000.0, 0.0), (0.0, 5000.0), (300.0, -300.0)] {
            let (lo, hi) = wash_window_after_drag(&d, delta);
            assert!(hi > lo, "{delta:?}: {lo} {hi}");
        }
    }

    #[test]
    fn probe_suffix_gives_gray_and_percent() {
        assert_eq!(
            dose_measure_suffix(None, Some(26.2429), Some(60.0), "Gy", false),
            "Dose 26.24 Gy (43.7 %)"
        );
        assert_eq!(
            dose_measure_suffix(None, Some(26.2429), None, "Gy", false),
            "Dose 26.24 Gy"
        );
        assert_eq!(dose_measure_suffix(None, None, Some(60.0), "Gy", false), "");
    }

    #[test]
    fn roi_suffix_gives_dmax_and_dmean() {
        let stats = VolumeStats {
            min: 0.0,
            max: 64.9393,
            mean: 60.5,
            std_dev: 0.0,
            voxels: 40,
        };
        assert_eq!(
            dose_measure_suffix(Some(&stats), None, Some(60.0), "Gy", false),
            "Dmax 64.94 Gy · Dmean 60.50 Gy"
        );
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        assert_eq!(
            dose_measure_suffix(Some(&stats), None, Some(60.0), "Gy", false),
            "Dmax 64.94 Gy · Dmoy 60.50 Gy"
        );
    }

    /// A dose error stack: one ERROR instance « err », PLAN.
    fn error_stack() -> ImageStack {
        dose_stack_with(
            &[("err", "PLAN")],
            "F",
            json!({"30040004": {"vr": "CS", "Value": ["ERROR"]}}),
        )
    }

    #[test]
    fn a_dose_error_display_is_signed_and_back() {
        let stack = error_stack();
        assert_eq!(instance_is_error(&stack, "err"), Some(true));
        assert_eq!(instance_is_error(&stack, "gone"), None);
        let mut d = DoseDisplay {
            reference: Some(60.0),
            window_pct: Some((50.0, 110.0)),
            ..DoseDisplay::fusion("dose", "err", "ct")
        };
        assert_eq!(d.window(), (50.0, 110.0));
        assert!(fit_to_type(&mut d, true));
        assert!(d.error);
        assert_eq!(d.colormap, Colormap::Diverging);
        assert_eq!(d.window(), (-100.0, 100.0));
        assert_eq!(
            d.reference, None,
            "a dose's typed reference is not an error's"
        );
        assert_eq!(
            d.levels.iter().map(|l| l.percent).collect::<Vec<_>>(),
            vec![75.0, 50.0, 25.0]
        );
        // Settled: nothing more to write (the effect stops there).
        assert!(!fit_to_type(&mut d, true));
        assert!(fit_to_type(&mut d, false));
        assert_eq!(d.colormap, Colormap::Rainbow);
        assert_eq!(d.window(), DEFAULT_WINDOW_PCT);
        assert_eq!(d.levels, levels(&PRESET_STANDARD));
    }

    #[test]
    fn a_dose_error_draws_each_level_on_both_sides() {
        let mut d = DoseDisplay::fusion("dose", "err", "ct");
        fit_to_type(&mut d, true);
        d.levels[1].visible = false;
        assert_eq!(
            display_thresholds(&d, 2.0),
            vec![(75.0, 1.5), (25.0, 0.5), (-25.0, -0.5), (-75.0, -1.5)]
        );
        assert_eq!(line_color(&d, 75.0), error_color(75.0));
        assert_eq!(line_color(&d, -75.0), error_color(-75.0));
        assert_eq!(
            display_level_label(&d, -75.0, 2.0, &DoseUnits::Gy),
            "−1.50 Gy · −75 %"
        );
        assert_eq!(
            display_level_label(&d, 25.0, 2.0, &DoseUnits::Gy),
            "+0.50 Gy · +25 %"
        );
        d.unit = DoseUnitChoice::Percent;
        assert_eq!(
            display_level_label(&d, 25.0, 2.0, &DoseUnits::Gy),
            "+25 % · +0.50 Gy"
        );
        // A dose keeps its lines and labels.
        let dose = DoseDisplay::fusion("dose", "plan", "ct");
        assert_eq!(display_thresholds(&dose, 60.0).len(), PRESET_STANDARD.len());
        assert_eq!(
            display_level_label(&dose, 95.0, 60.0, &DoseUnits::Gy),
            level_label(95.0, 60.0, DoseUnitChoice::Gy, &DoseUnits::Gy)
        );
    }

    #[test]
    fn a_dose_error_hides_its_band_only() {
        let mut d = DoseDisplay::fusion("dose", "err", "ct");
        assert_eq!(wash_band_gy(&d, 2.0), None);
        fit_to_type(&mut d, true);
        assert_eq!(wash_band_gy(&d, 2.0), Some(0.2));
        assert_eq!(wash_window_gy(&d, 2.0), (-2.0, 2.0));
        d.band_pct = -5.0;
        assert_eq!(wash_band_gy(&d, 2.0), Some(0.0));
    }

    #[test]
    fn a_dose_error_refers_to_its_largest_difference() {
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        let stack = error_stack();
        let mut v = volume_of(&stack, "err");
        v.minimum = -2.5;
        v.maximum = 1.0;
        assert!(v.is_error());
        assert_eq!(v.automatic_reference(), 2.5);
        assert_eq!(v.texture_scale(), 2.5);
        let mut d = DoseDisplay::fusion("dose", "err", "ct");
        fit_to_type(&mut d, true);
        // Never the plan's prescription, never « waiting for the plan ».
        let r = resolved_reference(&d, &v, None).unwrap();
        assert_eq!((r.gy, r.source.key()), (2.5, "maximum"));
        assert!(source_text(&r.source).contains("écart"));
        assert_eq!(unit_label(&d, &v.info), "Δ Gy");
        d.unit = DoseUnitChoice::Percent;
        assert_eq!(unit_label(&d, &v.info), "Δ %");
    }

    #[test]
    fn dose_errors_read_signed() {
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        assert_eq!(format_signed(0.523), "+0.52");
        assert_eq!(format_signed(-1.1), "−1.10");
        assert_eq!(format_signed(-0.001), "0.00");
        assert_eq!(format_signed_percent(-29.96), "−30.0");
        assert_eq!(format_signed_percent(0.01), "0.0");
        assert_eq!(
            dose_measure_suffix(None, Some(-0.6), Some(2.0), "Gy", true),
            "Écart −0.60 Gy (−30.0 %)"
        );
        let stats = VolumeStats {
            min: -1.2,
            max: 0.4,
            mean: -0.35,
            std_dev: 0.0,
            voxels: 12,
        };
        assert_eq!(
            dose_measure_suffix(Some(&stats), None, Some(2.0), "Gy", true),
            "Écart min −1.20 Gy · max +0.40 Gy · moy −0.35 Gy"
        );
        assert_eq!(dose_type_text(&DoseType::Error), "écart de dose (ERROR)");
        assert_eq!(
            dose_type_text(&DoseType::Other(String::new())),
            "non précisé"
        );
    }
}
