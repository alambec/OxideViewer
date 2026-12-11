//! PET fusion in the viewer: what each cell shows of a PET series
//! (`PetDisplay`), the PET volumes of the workspace, built as their frames
//! arrive (`PetVolumes`, created under the workspace `Owner` like
//! `PresentationStates`), and the pure rules of the interface.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use oxideviewer_core::camera::drag_window;
use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::fusion::{
    BaseCandidate, NoBase, VolumeStats, choose_base_own_study_first, default_window, overlap_mm,
};
use oxideviewer_core::image::{VoiFunction, VoiWindow};
use oxideviewer_core::pet::{PetInfo, PetScale, ScanReference, SuvFactor, SuvUnavailable};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::SeriesSummary;
use oxideviewer_core::volume::Volume;

use crate::data::{DownloadPriority, SeriesStore};
use crate::i18n::{tr, trf};
use crate::overlay_volumes::{NO_REDUCTION, OverlayKey, OverlayVolumeState, OverlayVolumes};

/// Memory allowed for one PET volume (as an MPR volume).
pub const PET_BUDGET_BYTES: usize = crate::overlay_volumes::OVERLAY_BUDGET_BYTES;
/// Opacity of a new fusion.
pub const DEFAULT_OPACITY: f64 = 0.5;
/// Upper bounds of the SUV presets (lower bound 0).
pub const SUV_PRESETS: [f64; 4] = [3.0, 5.0, 10.0, 20.0];

/// Whether a series holds PET images.
pub fn is_pet_series(series: &SeriesSummary) -> bool {
    series.modality.trim() == "PT"
}

/// How a cell shows its PET series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PetMode {
    /// Over an anatomical series (the cell's series).
    Fusion,
    /// The PET series itself (the cell's series).
    Alone,
}

/// The PET series of a cell and how it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct PetDisplay {
    pub pet_series: String,
    pub mode: PetMode,
    /// The anatomical series it fuses onto, or fused onto before « TEP seule ».
    pub base: Option<String>,
    pub colormap: Colormap,
    /// Window of the fusion, in modality values; `None`: the default one.
    pub window: Option<(f64, f64)>,
    pub opacity: f64,
    pub visible: bool,
}

impl PetDisplay {
    pub fn fusion(pet_series: &str, base: &str) -> PetDisplay {
        PetDisplay {
            pet_series: pet_series.to_owned(),
            mode: PetMode::Fusion,
            base: Some(base.to_owned()),
            colormap: Colormap::HotIron,
            window: None,
            opacity: DEFAULT_OPACITY,
            visible: true,
        }
    }

    pub fn alone(pet_series: &str, base: Option<&str>) -> PetDisplay {
        PetDisplay {
            pet_series: pet_series.to_owned(),
            mode: PetMode::Alone,
            base: base.map(str::to_owned),
            colormap: Colormap::GreyInverted,
            window: None,
            opacity: DEFAULT_OPACITY,
            visible: true,
        }
    }

    /// The same PET fused onto `base` (another series of its frame of
    /// reference the cell now shows): a fused PET keeps its settings, a PET
    /// shown alone takes those of a fusion.
    pub fn rebased(&self, base: &str) -> PetDisplay {
        match self.mode {
            PetMode::Fusion => PetDisplay {
                base: Some(mpr_source(base).to_owned()),
                ..self.clone()
            },
            PetMode::Alone => PetDisplay {
                visible: self.visible,
                ..PetDisplay::fusion(&self.pet_series, mpr_source(base))
            },
        }
    }

    /// The series the cell shows with this display.
    pub fn shown_series(&self) -> Option<&str> {
        match self.mode {
            PetMode::Fusion => self.base.as_deref(),
            PetMode::Alone => Some(&self.pet_series),
        }
    }
}

/// Whether a cell keeps its PET display when it is given `series`: its own
/// PET series or the series it fuses onto (an MPR plane of either counts).
pub fn keeps_pet(display: &PetDisplay, series: &str) -> bool {
    let source = mpr_source(series);
    source == display.pet_series || Some(source) == display.base.as_deref().map(mpr_source)
}

/// Source series of an MPR plane UID (`mpr:<plane>:<series>`), else the UID.
pub fn mpr_source(series: &str) -> &str {
    series
        .strip_prefix("mpr:")
        .and_then(|rest| rest.split_once(':'))
        .map_or(series, |(_, source)| source)
}

/// A PET volume ready to fuse, with what its metadata says.
#[derive(Debug)]
pub struct PetVolume {
    pub volume: Volume,
    pub info: PetInfo,
    pub scale: PetScale,
    pub suv: Result<SuvFactor, SuvUnavailable>,
    /// In modality values.
    pub default_window: (f64, f64),
    /// `texture_scale`, computed the first time the 3D asks for it.
    texture_scale: OnceLock<f32>,
}

impl PetVolume {
    pub fn new(volume: Volume, info: PetInfo) -> PetVolume {
        let (scale, suv) = PetScale::of(&info);
        let default_window = default_window(&volume, &scale, suv.is_ok());
        PetVolume {
            volume,
            info,
            scale,
            suv,
            default_window,
            texture_scale: OnceLock::new(),
        }
    }

    /// Largest finite absolute value of the volume (1 when there is none,
    /// or when it is 0): the 3D view uploads `v / texture_scale`, so that
    /// activities beyond the 65 504 of a half float stay finite. Computed
    /// on the first call (a pass over every voxel), then kept: a PET only
    /// fused in 2D never pays for it.
    pub fn texture_scale(&self) -> f32 {
        *self
            .texture_scale
            .get_or_init(|| texture_scale_of(self.volume.values()))
    }

    /// Whether `texture_scale` has been computed (tests).
    #[cfg(test)]
    pub(crate) fn texture_scale_computed(&self) -> bool {
        self.texture_scale.get().is_some()
    }
}

/// What `VolumeRenderer::begin_overlay_upload` reads: the volume, without a
/// copy (the 3D view uploads the very volume of the 2D fusion).
impl Borrow<Volume> for PetVolume {
    fn borrow(&self) -> &Volume {
        &self.volume
    }
}

/// Values per block of `texture_scale_of`: one running maximum per lane.
const SCALE_LANES: usize = 16;

/// Largest finite absolute value of `values`; 1 when there is none or it is 0.
/// One running maximum per lane of `SCALE_LANES` values (the compiler turns
/// the lanes into vector operations), then the largest of them.
fn texture_scale_of(values: &[f32]) -> f32 {
    // |v| when finite, else 0 (`a < ∞` is false for NaN and the infinities).
    let finite_abs = |v: f32| {
        let a = v.abs();
        if a < f32::INFINITY { a } else { 0.0 }
    };
    let mut lanes = [0.0f32; SCALE_LANES];
    let (blocks, rest) = values.as_chunks::<SCALE_LANES>();
    for block in blocks {
        for (m, &v) in lanes.iter_mut().zip(block) {
            let a = finite_abs(v);
            *m = if a > *m { a } else { *m };
        }
    }
    let max = lanes
        .into_iter()
        .chain(rest.iter().map(|&v| finite_abs(v)))
        .fold(0.0f32, f32::max);
    if max > 0.0 { max } else { 1.0 }
}

/// Where the PET volume of a series stands.
pub type PetVolumeState = OverlayVolumeState<PetVolume>;

/// Window of a fusion, in modality values: the cell's, else the default.
pub fn fusion_window(display: &PetDisplay, volume: &PetVolume) -> (f64, f64) {
    display.window.unwrap_or(volume.default_window)
}

/// The PET volumes of the workspace, one per PET series fused somewhere.
pub type PetVolumes = OverlayVolumes<PetVolume>;

fn build_pet(volume: Volume, stack: &ImageStack, _: Range<usize>) -> Result<PetVolume, String> {
    Ok(PetVolume::new(
        volume,
        PetInfo::from_instances(&stack.instances),
    ))
}

fn unreadable_pet(n: usize) -> String {
    trf("{n} coupes TEP illisibles", &[("n", n.to_string())])
}

impl OverlayVolumes<PetVolume> {
    /// State of the volume of PET series `series_uid` (tracked).
    pub fn state(&self, series_uid: &str) -> Option<PetVolumeState> {
        self.state_of(&OverlayKey::series(series_uid))
    }

    /// The volume of `series_uid` if built (untracked).
    pub fn ready_untracked(&self, series_uid: &str) -> Option<Arc<PetVolume>> {
        self.ready_of_untracked(&OverlayKey::series(series_uid))
    }

    /// Starts building the volume of `store` (a PET series) from its frames
    /// as they arrive; idempotent.
    pub fn ensure(&self, store: &SeriesStore) {
        self.ensure_key(
            store,
            OverlayKey::series(store.series_uid()),
            build_pet,
            NO_REDUCTION,
            unreadable_pet,
        );
    }

    /// Forgets the volumes of the PET series not in `used`.
    pub fn retain(&self, used: &[String]) {
        let keys: Vec<OverlayKey> = used.iter().map(|s| OverlayKey::series(s)).collect();
        self.retain_keys(&keys);
    }
}

/// Download priority of the PET series fused in the visible cells
/// (`(cell, display)`): that of their cell, the best one when fused in
/// several. A PET shown alone is the cell's own series, already counted.
pub fn pet_priorities(
    cells: &[(usize, Option<&PetDisplay>)],
    active: usize,
) -> Vec<(String, DownloadPriority)> {
    let mut best: HashMap<String, DownloadPriority> = HashMap::new();
    for (cell, display) in cells {
        let Some(d) = display.filter(|d| d.mode == PetMode::Fusion) else {
            continue;
        };
        let priority = if *cell == active {
            DownloadPriority::Active
        } else {
            DownloadPriority::Shown(*cell)
        };
        best.entry(d.pet_series.clone())
            .and_modify(|p| *p = (*p).min(priority))
            .or_insert(priority);
    }
    let mut list: Vec<_> = best.into_iter().collect();
    list.sort();
    list
}

/// What opening a PET series shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PetOpening {
    /// Fused onto this anatomical series.
    Fuse { base: String },
    /// Alone, and why.
    Alone { reason: String },
}

/// Opening PET `pet` in a cell showing `preferred`: fused onto the series
/// `choose_base` picks, a series of its own study (`own`, BF-06) first,
/// alone (with the reason) when none qualifies or the PET makes no volume.
pub fn open_pet(
    pet: &ImageStack,
    candidates: &[BaseCandidate],
    preferred: Option<&str>,
    own: &[&str],
) -> PetOpening {
    if let Err(e) = Volume::validate(pet, PET_BUDGET_BYTES) {
        return PetOpening::Alone {
            reason: trf("TEP affichée seule : {e}", &[("e", e.to_string())]),
        };
    }
    match choose_base_own_study_first(pet, candidates, preferred.as_slice(), own) {
        Ok(base) => PetOpening::Fuse { base },
        Err(NoBase::NoFrameOfReference) => PetOpening::Alone {
            reason: tr("La TEP n'a pas de repère patient : TEP affichée seule").into(),
        },
        Err(NoBase::NoCandidate) => PetOpening::Alone {
            reason: tr("Aucune série anatomique dans le repère de la TEP : TEP affichée seule")
                .into(),
        },
    }
}

/// PET series (of `pets`) a cell showing `base` can fuse: same frame of
/// reference, overlapping it.
pub fn pets_for<'a>(base: &ImageStack, pets: &[(&'a str, &ImageStack)]) -> Vec<&'a str> {
    let frame = base
        .instances
        .first()
        .and_then(|m| m.frame_of_reference_uid.as_deref())
        .filter(|f| !f.trim().is_empty());
    let Some(frame) = frame else {
        return Vec::new();
    };
    pets.iter()
        .filter(|(_, pet)| {
            pet.instances
                .first()
                .and_then(|m| m.frame_of_reference_uid.as_deref())
                == Some(frame)
                && overlap_mm(pet, base) > 0.0
        })
        .map(|(uid, _)| *uid)
        .collect()
}

/// Value of the colour scale's data attributes: two decimals, never `-0.00`.
pub fn scale_attr(v: f64) -> String {
    let s = format!("{v:.2}");
    if s == "-0.00" { "0.00".into() } else { s }
}

/// Value shown on the colour scale: fewer decimals for larger values.
pub fn scale_label(v: f64) -> String {
    let s = match v.abs() {
        a if a >= 100.0 => format!("{v:.0}"),
        a if a >= 10.0 => format!("{v:.1}"),
        _ => format!("{v:.2}"),
    };
    if s.trim_start_matches('-')
        .chars()
        .all(|c| c == '0' || c == '.')
    {
        s.trim_start_matches('-').to_owned()
    } else {
        s
    }
}

/// The fusion window after a drag (horizontal: width, vertical: centre, as
/// the image window), the upper bound kept above the lower one.
pub fn window_after_drag(window: (f64, f64), delta: (f64, f64)) -> (f64, f64) {
    let voi = VoiWindow {
        center: (window.0 + window.1) / 2.0,
        width: (window.1 - window.0).max(f64::MIN_POSITIVE),
        function: VoiFunction::LinearExact,
    };
    let v = drag_window(&voi, delta);
    let lower = v.center - v.width / 2.0;
    let upper = (v.center + v.width / 2.0).max(lower + f64::EPSILON * lower.abs().max(1.0));
    (lower, upper)
}

/// Window of a PET shown alone: 0–5 SUV when the SUV can be trusted, else
/// `None` (the image's own window, as for any series).
pub fn alone_initial_voi(scale: &PetScale, suv: bool) -> Option<VoiWindow> {
    suv.then(|| VoiWindow {
        center: scale.from_display(2.5),
        width: scale.from_display(5.0),
        function: VoiFunction::LinearExact,
    })
}

/// Lower and upper bounds of a window of modality values.
pub fn voi_bounds(voi: &VoiWindow) -> (f64, f64) {
    (voi.center - voi.width / 2.0, voi.center + voi.width / 2.0)
}

/// What the SUV is computed from, as (label, value) lines.
pub fn suv_text(f: &SuvFactor, info: &PetInfo) -> Vec<(String, String)> {
    let mut lines = Vec::new();
    if let Some(w) = info.weight_kg {
        lines.push((tr("Poids").to_owned(), format!("{w:.1} kg")));
    }
    if let Some(d) = info.dose_bq {
        lines.push((
            tr("Dose injectée").to_owned(),
            format!("{:.1} MBq", d / 1e6),
        ));
    }
    if f.decay_s > 0.0 {
        lines.push((
            tr("Délai depuis l'injection").to_owned(),
            format!("{:.0} min", f.decay_s / 60.0),
        ));
    }
    let reference = match f.reference {
        ScanReference::Series => tr("heure de la série"),
        ScanReference::GePrivate => tr("heure d'acquisition GE (privée)"),
        ScanReference::EarliestAcquisition => tr("première acquisition"),
    };
    lines.push((tr("Heure de référence").to_owned(), reference.to_owned()));
    if !info.radiopharmaceutical.is_empty() {
        lines.push((
            tr("Radiopharmaceutique").to_owned(),
            info.radiopharmaceutical.clone(),
        ));
    }
    lines
}

/// Why the SUV is not shown, in the interface language.
pub fn unavailable_text(u: &SuvUnavailable) -> String {
    match u {
        SuvUnavailable::NotCorrected => tr("Images non corrigées de l'atténuation").into(),
        SuvUnavailable::NotDecayCorrected => tr("Images non corrigées de la décroissance").into(),
        SuvUnavailable::Units(unit) => {
            trf("Unités {u} non convertibles en SUV", &[("u", unit.clone())])
        }
        SuvUnavailable::MissingWeight => tr("Poids du patient absent").into(),
        SuvUnavailable::ImplausibleWeight(w) => trf(
            "Poids du patient invraisemblable ({w} kg)",
            &[("w", format!("{w}"))],
        ),
        SuvUnavailable::MissingDose => tr("Dose injectée absente").into(),
        SuvUnavailable::ImplausibleDose(d) => trf(
            "Dose injectée invraisemblable ({d} Bq)",
            &[("d", format!("{d}"))],
        ),
        SuvUnavailable::MissingHalfLife => tr("Demi-vie du radionucléide absente").into(),
        SuvUnavailable::MissingInjectionTime => tr("Heure d'injection absente").into(),
        SuvUnavailable::MissingScanTime => tr("Heure d'acquisition absente").into(),
        SuvUnavailable::InjectionAfterScan => tr("Injection postérieure à l'acquisition").into(),
        SuvUnavailable::TooLate(h) => trf(
            "Acquisition plus de 24 h après l'injection ({h} h)",
            &[("h", format!("{h:.0}"))],
        ),
    }
}

/// PET part of a measurement text: SUVmax and mean of a region, or the
/// value of a probe, in the unit shown.
pub fn pet_measure_suffix(
    stats: Option<&VolumeStats>,
    probe: Option<f64>,
    scale: &PetScale,
) -> String {
    let unit = scale.unit.label();
    if let Some(s) = stats {
        let (max, mean) = (scale.to_display(s.max), scale.to_display(s.mean));
        return match scale.unit {
            oxideviewer_core::pet::DisplayUnit::SuvBw => trf(
                "SUVmax {max} · SUVmoy {mean}",
                &[("max", format!("{max:.2}")), ("mean", format!("{mean:.2}"))],
            ),
            _ => trf(
                "TEP max {max} · moy {mean} {u}",
                &[
                    ("max", format!("{max:.2}")),
                    ("mean", format!("{mean:.2}")),
                    ("u", unit),
                ],
            ),
        };
    }
    match probe {
        Some(v) => format!("{} {:.2} {unit}", tr("TEP"), scale.to_display(v)),
        None => String::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::pet::DisplayUnit;
    use oxideviewer_core::study::{InstanceMeta, sort_instances};
    use serde_json::json;

    /// A volume of `n` 8 × 8 slices (4 mm) whose voxels are `value(k)` in slice `k`.
    fn volume_of_slices(n: usize, value: impl Fn(usize) -> f32) -> Volume {
        let s = stack("p", "f", n, 0.0);
        let mut b = oxideviewer_core::volume::VolumeBuilder::new(&s, 64 << 20).unwrap();
        for k in 0..n {
            assert!(b.insert(k, &vec![value(k); 64]));
        }
        b.finish().unwrap()
    }

    pub(crate) fn test_info() -> PetInfo {
        PetInfo {
            units: oxideviewer_core::pet::PetUnits::BqMl,
            attenuation_corrected: true,
            decay_corrected: true,
            decay_correction: oxideviewer_core::pet::DecayCorrection::Start,
            weight_kg: None,
            dose_bq: None,
            half_life_s: None,
            injection: None,
            injection_time_only: false,
            series_time: None,
            earliest_acquisition: None,
            ge_scan_time: None,
            philips_suv_factor: None,
            philips_activity_factor: None,
            radiopharmaceutical: String::new(),
        }
    }

    #[test]
    fn texture_scale_keeps_high_activities() {
        use oxideviewer_core::vrt::{f16_bits_to_f32, f32_to_f16_bits};
        let v = volume_of_slices(4, |k| [0.0, 1500.5, 1.0e6, -3.0e5][k]);
        let pet = PetVolume::new(v, test_info());
        let scale = pet.texture_scale();
        assert_eq!(scale, 1.0e6);
        for x in [0.0f32, 1500.5, 1.0e6, -3.0e5] {
            let back = f16_bits_to_f32(f32_to_f16_bits(x / scale)) * scale;
            assert!(
                (back - x).abs() <= 1e-3 * x.abs().max(1.0),
                "{x} came back as {back}"
            );
        }
        // Nothing but zero, or NaN, or infinities: 1.
        for fill in [0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let pet = PetVolume::new(volume_of_slices(3, |_| fill), test_info());
            assert_eq!(pet.texture_scale(), 1.0);
        }
        // A NaN voxel does not hide the finite ones.
        let pet = PetVolume::new(
            volume_of_slices(3, |k| if k < 2 { f32::NAN } else { 7.0 }),
            test_info(),
        );
        assert_eq!(pet.texture_scale(), 7.0);
    }

    #[test]
    fn texture_scale_waits_for_the_3d() {
        // Built for the 2D fusion: no pass over the voxels yet.
        let pet = PetVolume::new(volume_of_slices(3, |k| k as f32 * 2.0), test_info());
        assert!(!pet.texture_scale_computed());
        assert_eq!(pet.texture_scale(), 4.0);
        assert!(pet.texture_scale_computed());
        // Kept: the same value again.
        assert_eq!(pet.texture_scale(), 4.0);
    }

    /// The scale as a plain fold over every value (the rule `texture_scale_of`
    /// computes by blocks).
    fn texture_scale_folded(values: &[f32]) -> f32 {
        let max = values
            .iter()
            .filter(|v| v.is_finite())
            .fold(0.0f32, |m, v| m.max(v.abs()));
        if max > 0.0 { max } else { 1.0 }
    }

    #[test]
    fn texture_scale_by_blocks_is_the_fold() {
        // Deterministic values: negatives, NaN, ±∞, subnormals, zeros, the
        // largest finite floats, at positions that move with the length.
        let value = |k: usize| -> f32 {
            match (k * 7919) % 23 {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => f32::NEG_INFINITY,
                3 => -0.0,
                4 => f32::MIN_POSITIVE / 8.0,
                5 => -(k as f32) * 3.5,
                6 => f32::MAX,
                7 => f32::MIN,
                r => (r as f32 - 11.0) * (k as f32 + 1.0),
            }
        };
        for len in [
            0, 1, 2, 15, 16, 17, 31, 32, 33, 47, 255, 256, 257, 1000, 1023, 4099,
        ] {
            let values: Vec<f32> = (0..len).map(value).collect();
            assert_eq!(
                texture_scale_of(&values).to_bits(),
                texture_scale_folded(&values).to_bits(),
                "{len}"
            );
            // Without the extremes of the float range: the largest |v| is not
            // always in the first block, nor in a whole block.
            let tame: Vec<f32> = values
                .iter()
                .map(|&v| {
                    if v.abs() > 1.0e30 && v.is_finite() {
                        0.5
                    } else {
                        v
                    }
                })
                .collect();
            assert_eq!(
                texture_scale_of(&tame).to_bits(),
                texture_scale_folded(&tame).to_bits(),
                "{len}, tame"
            );
        }
        // The largest value in the last, partial block, or alone among NaN / ∞.
        for len in [17, 33, 1001] {
            let mut values = vec![-1.0f32; len];
            values[len - 1] = -9.0;
            assert_eq!(texture_scale_of(&values), 9.0, "{len}");
            let mut odd = vec![f32::NAN; len];
            odd[0] = f32::INFINITY;
            odd[len / 2] = -2.5;
            assert_eq!(texture_scale_of(&odd), 2.5, "{len}");
        }
        // Nothing finite and non-zero: 1.
        for fill in [0.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for len in [0, 5, 16, 40] {
                assert_eq!(texture_scale_of(&vec![fill; len]), 1.0, "{fill} × {len}");
            }
        }
    }

    #[test]
    fn rebased_pet_follows_the_new_base() {
        let mut fused = PetDisplay::fusion("pet", "t1");
        fused.opacity = 0.3;
        let r = fused.rebased("t2");
        assert_eq!(
            (r.mode, r.base.as_deref(), r.opacity),
            (PetMode::Fusion, Some("t2"), 0.3)
        );
        let mut alone = PetDisplay::alone("pet", None);
        alone.visible = false;
        let r = alone.rebased("mpr:Coronal:ct");
        assert_eq!(
            r,
            PetDisplay {
                visible: false,
                ..PetDisplay::fusion("pet", "ct")
            }
        );
    }

    fn stack(prefix: &str, frame: &str, images: usize, z0: f64) -> ImageStack {
        let mut instances: Vec<InstanceMeta> = (0..images)
            .map(|k| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": [prefix]},
                        "00080018": {"vr": "UI", "Value": [format!("{prefix}.{k}")]},
                        "00200052": {"vr": "UI", "Value": [frame]},
                        "00280010": {"vr": "US", "Value": [8]},
                        "00280011": {"vr": "US", "Value": [8]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [0.0, 0.0, z0 + 4.0 * k as f64]},
                        "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                        "00280030": {"vr": "DS", "Value": [4.0, 4.0]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    fn display(mode: PetMode, pet: &str) -> PetDisplay {
        match mode {
            PetMode::Fusion => PetDisplay::fusion(pet, "ct"),
            PetMode::Alone => PetDisplay::alone(pet, None),
        }
    }

    #[test]
    fn fused_pet_gets_the_priority_of_its_cell() {
        let d = display(PetMode::Fusion, "pt");
        assert_eq!(
            pet_priorities(&[(1, Some(&d)), (0, None)], 1),
            [("pt".to_owned(), DownloadPriority::Active)]
        );
        assert_eq!(
            pet_priorities(&[(2, Some(&d))], 0),
            [("pt".to_owned(), DownloadPriority::Shown(2))]
        );
    }

    #[test]
    fn pet_shown_in_two_cells_gets_the_best_priority() {
        let d = display(PetMode::Fusion, "pt");
        assert_eq!(
            pet_priorities(&[(3, Some(&d)), (1, Some(&d))], 0),
            [("pt".to_owned(), DownloadPriority::Shown(1))]
        );
    }

    #[test]
    fn alone_pet_is_not_listed_twice() {
        let d = display(PetMode::Alone, "pt");
        assert!(pet_priorities(&[(0, Some(&d))], 0).is_empty());
    }

    #[test]
    fn display_defaults_follow_the_mode() {
        let f = PetDisplay::fusion("pt", "ct");
        assert_eq!(
            (f.colormap, f.opacity, f.visible),
            (Colormap::HotIron, 0.5, true)
        );
        assert_eq!(f.shown_series(), Some("ct"));
        let a = PetDisplay::alone("pt", Some("ct"));
        assert_eq!(a.colormap, Colormap::GreyInverted);
        assert_eq!(a.shown_series(), Some("pt"));
    }

    #[test]
    fn opening_a_pet_fuses_onto_the_shown_ct() {
        let (pet, ct, mr) = (
            stack("pt", "F", 10, 0.0),
            stack("ct", "F", 10, 0.0),
            stack("mr", "F", 10, 0.0),
        );
        let candidates = [
            BaseCandidate {
                series_uid: "ct",
                modality: "CT",
                series_number: Some(1),
                stack: &ct,
            },
            BaseCandidate {
                series_uid: "mr",
                modality: "MR",
                series_number: Some(2),
                stack: &mr,
            },
        ];
        assert_eq!(
            open_pet(&pet, &candidates, None, &[]),
            PetOpening::Fuse { base: "ct".into() }
        );
        assert_eq!(
            open_pet(&pet, &candidates, Some("mr"), &[]),
            PetOpening::Fuse { base: "mr".into() }
        );
    }

    #[test]
    fn opening_a_pet_without_base_opens_it_alone() {
        let (pet, other) = (stack("pt", "F", 10, 0.0), stack("ct", "G", 10, 0.0));
        let candidates = [BaseCandidate {
            series_uid: "ct",
            modality: "CT",
            series_number: None,
            stack: &other,
        }];
        assert!(matches!(
            open_pet(&pet, &candidates, None, &[]),
            PetOpening::Alone { .. }
        ));
        // Two images make no volume.
        let short = stack("pt", "F", 2, 0.0);
        assert!(matches!(
            open_pet(&short, &[], None, &[]),
            PetOpening::Alone { .. }
        ));
    }

    #[test]
    fn assign_keeps_the_pet_display_for_its_own_series_only() {
        let d = PetDisplay::fusion("pt", "ct");
        assert!(keeps_pet(&d, "ct"));
        assert!(keeps_pet(&d, "pt"));
        assert!(keeps_pet(&d, "mpr:Coronal:ct"));
        assert!(!keeps_pet(&d, "mr"));
        assert_eq!(mpr_source("mpr:Axial:1.2.3"), "1.2.3");
        assert_eq!(mpr_source("1.2.3"), "1.2.3");
    }

    #[test]
    fn mpr_planes_keep_the_pet_display() {
        let d = PetDisplay::fusion("pt", "ct");
        for plane in ["Axial", "Coronal", "Sagittal"] {
            assert!(keeps_pet(&d, &format!("mpr:{plane}:ct")));
        }
        let alone = PetDisplay::alone("pt", None);
        assert!(keeps_pet(&alone, "mpr:Axial:pt"));
    }

    #[test]
    fn pets_for_lists_same_frame_pets_only() {
        let (ct, a, b, far) = (
            stack("ct", "F", 10, 0.0),
            stack("a", "F", 10, 0.0),
            stack("b", "G", 10, 0.0),
            stack("far", "F", 10, 500.0),
        );
        assert_eq!(pets_for(&ct, &[("a", &a), ("b", &b), ("far", &far)]), ["a"]);
    }

    #[test]
    fn scale_values_are_formatted_with_two_decimals() {
        assert_eq!(scale_attr(5.0), "5.00");
        assert_eq!(scale_attr(-0.0001), "0.00");
        assert_eq!(scale_label(2.5), "2.50");
        assert_eq!(scale_label(12.25), "12.2");
        assert_eq!(scale_label(16887.6), "16888");
        assert_eq!(scale_label(-0.0), "0.00");
    }

    #[test]
    fn drag_keeps_upper_above_lower() {
        let (lower, upper) = window_after_drag((0.0, 1000.0), (0.0, 100.0));
        assert!(lower > 0.0 && upper > lower);
        let (lower, upper) = window_after_drag((0.0, 1000.0), (-1e6, 0.0));
        assert!(upper > lower, "{lower} {upper}");
    }

    #[test]
    fn alone_view_starts_at_suv_0_to_5() {
        let scale = PetScale {
            unit: DisplayUnit::SuvBw,
            factor: 0.001,
        };
        let voi = alone_initial_voi(&scale, true).unwrap();
        assert_eq!(voi_bounds(&voi), (0.0, 5000.0));
        assert_eq!(voi.function, VoiFunction::LinearExact);
        assert_eq!(alone_initial_voi(&scale, false), None);
    }

    #[test]
    fn every_suv_unavailable_has_a_text() {
        // The messages checked are the French source texts.
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        for u in [
            SuvUnavailable::NotCorrected,
            SuvUnavailable::NotDecayCorrected,
            SuvUnavailable::Units("CNTS".into()),
            SuvUnavailable::MissingWeight,
            SuvUnavailable::ImplausibleWeight(0.0),
            SuvUnavailable::MissingDose,
            SuvUnavailable::ImplausibleDose(1.0),
            SuvUnavailable::MissingHalfLife,
            SuvUnavailable::MissingInjectionTime,
            SuvUnavailable::MissingScanTime,
            SuvUnavailable::InjectionAfterScan,
            SuvUnavailable::TooLate(30.0),
        ] {
            assert!(!unavailable_text(&u).is_empty());
        }
        assert_eq!(
            unavailable_text(&SuvUnavailable::MissingWeight),
            "Poids du patient absent"
        );
    }

    #[test]
    fn suffix_of_a_roi_gives_max_and_mean() {
        // The messages checked are the French source texts.
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        let scale = PetScale {
            unit: DisplayUnit::SuvBw,
            factor: 0.5,
        };
        let stats = VolumeStats {
            min: 0.0,
            max: 8.0,
            mean: 6.0,
            std_dev: 0.0,
            voxels: 3,
        };
        assert_eq!(
            pet_measure_suffix(Some(&stats), None, &scale),
            "SUVmax 4.00 · SUVmoy 3.00"
        );
        assert_eq!(
            pet_measure_suffix(None, Some(8.0), &scale),
            "TEP 4.00 SUVbw"
        );
        assert_eq!(pet_measure_suffix(None, None, &scale), "");
    }

    #[test]
    fn suffix_without_suv_uses_the_native_unit() {
        // The messages checked are the French source texts.
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        let scale = PetScale {
            unit: DisplayUnit::BqMl,
            factor: 1.0,
        };
        let stats = VolumeStats {
            min: 0.0,
            max: 8.0,
            mean: 6.0,
            std_dev: 0.0,
            voxels: 3,
        };
        assert_eq!(
            pet_measure_suffix(Some(&stats), None, &scale),
            "TEP max 8.00 · moy 6.00 Bq/ml"
        );
    }
}
