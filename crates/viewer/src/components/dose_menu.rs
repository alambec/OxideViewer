//! The « Dose » badge of a viewport (a shortcut to the « Dose » tab) and the
//! « Dose » tab of the right panel: which RT Dose to overlay (or none), which
//! instance, dose wash or isodose lines, unit, reference dose and where it
//! comes from, wash window and colours, isodose levels. On a 3D cell the
//! same tab sets the dose of its CT's 3D: wash (a MIP) or isosurfaces of the
//! levels, 8 at most (spec « vrt-rt-seg-dose » §9). A dose error (Dose Type
//! ERROR) is said as such, its window and levels are signed (about 0, on
//! both sides) and its wash hides the smallest differences.

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::image::{VoiFunction, VoiWindow};
use oxideviewer_core::isodose::{
    PRESET_ERROR, PRESET_ERROR_FINE, PRESET_HIGH, PRESET_LOW, PRESET_STANDARD, error_color,
    isodose_color, levels,
};
use oxideviewer_core::rtdose::{ERROR_WINDOW_PRESETS_PCT, WINDOW_PRESETS_PCT, is_rtdose};
use oxideviewer_core::rtplan::ReferenceDose;
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::SeriesSummary;

use crate::components::icons::eye_icon;
use crate::components::pet_menu::{colormap_name, option_meta};
use crate::components::viewport::ViewState;
use crate::dose::{
    DoseDisplay, DoseMode, DoseOverlay, DoseStyle, DoseUnitChoice, DoseVolumeState, PlanState,
    add_level, dose_attr, dose_type_text, format_percent, format_signed, instance_label,
    percent_of_shown, set_level_from_input, shown_of_dose, source_text, summation_text,
    wash_window_gy, window_pct_from_shown,
};
use crate::fusion::voi_bounds;
use crate::i18n::{tr, trf};
use crate::keymap::{KeyAction, hinted};
use crate::vrt::{isosurfaces_dropped, levels_dropped_text};

/// What the menu asks the workspace to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoseAction {
    /// Overlay this dose series on the cell's series, or remove the dose.
    Choose(Option<String>),
    /// Show this instance of the dose series.
    Instance(String),
    /// Show the DVHs the shown instance carries.
    FileDvh,
    /// Dose statistics of every structure of this structure set (SOP; `None`:
    /// none is loaded, the one the dose or its plan references is opened).
    PerStructure(Option<String>),
    /// Compute and show the DVHs of every structure of this structure set
    /// (SOP; `None` as for `PerStructure`).
    ComputeDvh(Option<String>),
}

/// What the viewport and the « Dose » tab derive from a cell's dose: the
/// shown dose, its reference, its wash window in the unit shown and how to
/// set it.
#[derive(Clone, Copy)]
pub struct DoseControls {
    /// The shown series is an RT Dose (shown alone).
    pub own_dose: Memo<bool>,
    /// The dose of the cell and its overlay (any mode).
    pub now: Memo<Option<(DoseDisplay, DoseOverlay)>>,
    /// A dose overlaid on the shown (anatomical) series.
    pub fusion: Memo<Option<(DoseDisplay, DoseOverlay)>>,
    /// The overlay of the cell's dose: volume, reference, instances, plan.
    pub overlay: Signal<Option<DoseOverlay>>,
    /// The unit shown: the one chosen, Gy instead of mGy for a dose that
    /// is not in Gy (`DoseUnitChoice::for_units`).
    pub unit: Memo<DoseUnitChoice>,
    /// The dose's reference (Gy) once known.
    pub reference: Signal<Option<ReferenceDose>>,
    /// Window of the shown dose wash in Gy: the cell's (overlay) or the
    /// view's (dose alone).
    pub window_gy: Signal<Option<(f64, f64)>>,
    /// The same in the unit shown.
    pub window: Signal<Option<(f64, f64)>>,
    /// Sets the window of the shown dose wash, given in the unit shown.
    pub set_window: Callback<(f64, f64)>,
}

impl DoseControls {
    /// The controls of a cell showing `stack`, whose dose is `dose` (overlay
    /// `overlay`) and view state `state`.
    pub fn new(
        stack: Signal<Option<Arc<ImageStack>>>,
        dose: RwSignal<Option<DoseDisplay>>,
        overlay: Signal<Option<DoseOverlay>>,
        state: RwSignal<ViewState>,
    ) -> Self {
        let own_dose = Memo::new(move |_| {
            stack.with(|s| {
                s.as_ref()
                    .and_then(|s| s.instances.first())
                    .is_some_and(is_rtdose)
            })
        });
        let now = Memo::new(move |_| -> Option<(DoseDisplay, DoseOverlay)> {
            Some((dose.get()?, overlay.get()?))
        });
        let fusion = Memo::new(move |_| -> Option<(DoseDisplay, DoseOverlay)> {
            if own_dose.get() {
                return None;
            }
            now.get().filter(|(d, _)| d.mode == DoseMode::Fusion)
        });
        let reference =
            Signal::derive(move || now.with(|n| n.as_ref().and_then(|(_, o)| o.reference.clone())));
        let window_gy = Signal::derive(move || -> Option<(f64, f64)> {
            if own_dose.get() {
                return Some(voi_bounds(&state.with(|s| s.voi)?));
            }
            let (d, _) = fusion.get()?;
            Some(wash_window_gy(&d, reference.get()?.gy))
        });
        let unit = Memo::new(move |_| {
            let chosen = dose.with(|d| d.as_ref().map_or(DoseUnitChoice::Gy, |d| d.unit));
            now.with(|n| {
                n.as_ref()
                    .and_then(|(_, o)| o.state.ready())
                    .map_or(chosen, |v| chosen.for_units(&v.info.units))
            })
        });
        let window = Signal::derive(move || -> Option<(f64, f64)> {
            let (lo, hi) = window_gy.get()?;
            let unit = unit.get();
            let r = reference.with(|r| r.as_ref().map(|r| r.gy));
            Some((shown_of_dose(lo, unit, r)?, shown_of_dose(hi, unit, r)?))
        });
        let set_window = Callback::new(move |shown: (f64, f64)| {
            if dose.with_untracked(Option::is_none) {
                return;
            }
            let Some(r) = now
                .get_untracked()
                .and_then(|(_, o)| o.reference)
                .map(|r| r.gy)
            else {
                return;
            };
            let Some(pct) = window_pct_from_shown(shown, unit.get_untracked(), r) else {
                return;
            };
            if own_dose.get_untracked() {
                let (lo, hi) = (r * pct.0 / 100.0, r * pct.1 / 100.0);
                state.update(|s| {
                    s.voi = Some(VoiWindow {
                        center: (lo + hi) / 2.0,
                        width: hi - lo,
                        function: VoiFunction::LinearExact,
                    });
                    s.user_voi = true;
                });
            }
            dose.update(|d| {
                if let Some(d) = d {
                    d.window_pct = Some(pct);
                }
            });
        });
        DoseControls {
            own_dose,
            now,
            fusion,
            overlay,
            unit,
            reference,
            window_gy,
            window,
            set_window,
        }
    }
}

/// The « Dose » tab of the right panel, for the active cell: which RT Dose to
/// overlay (or none), which instance, dose wash or isodose lines, unit,
/// reference dose and where it comes from, wash window and colours, isodose
/// levels.
#[component]
pub fn DosePanel(
    /// Dose series of the frame of reference that can be overlaid in the cell.
    available: Signal<Vec<SeriesSummary>>,
    /// How the cell shows its dose.
    display: RwSignal<Option<DoseDisplay>>,
    /// What the cell shows of its dose.
    controls: DoseControls,
    on_action: Callback<DoseAction>,
    /// Whether the shown instance carries DVHs.
    #[prop(optional, into)]
    file_dvh: Signal<bool>,
    /// Loaded structure sets of the dose's frame of reference: (SOP, name).
    #[prop(optional, into)]
    structure_sets: Signal<Vec<(String, String)>>,
    /// Progress or outcome of the last analysis.
    #[prop(optional, into)]
    analysis_status: Signal<Option<String>>,
    /// The active cell is a 3D cell (the 3D of a CT): « Aucune » stays
    /// offered (it removes the dose), the styles are the 3D's renders (wash
    /// as a MIP, isosurfaces, whose opacity the slider sets too), and the
    /// visible levels beyond the 8 shells are said.
    #[prop(optional)]
    vrt: bool,
) -> impl IntoView {
    let overlay = controls.overlay;
    let instances = Signal::derive(move || {
        overlay.with(|o| o.as_ref().map(|o| o.instances.clone()).unwrap_or_default())
    });
    let volume = Signal::derive(move || overlay.with(|o| o.as_ref().map(|o| o.state.clone())));
    let plan = Signal::derive(move || overlay.with(|o| o.as_ref().and_then(|o| o.plan.clone())));
    let reference = controls.reference;
    let window = controls.window;
    let on_window = controls.set_window;
    let own_dose = controls.own_dose;
    // Memos of the parts the structure depends on: the opacity slider must
    // not be rebuilt (and dropped from under the pointer) while it is dragged.
    let applied = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.dose_series.clone())));
    let mode = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.mode)));
    let style = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.style)));
    // The unit chosen (the selector) and the one shown (mGy only for a dose
    // in Gy).
    let chosen_unit =
        Memo::new(move |_| display.with(|d| d.as_ref().map_or(DoseUnitChoice::Gy, |d| d.unit)));
    let unit = controls.unit;
    // The shown dose is in Gy: mGy is offered.
    let absolute = Memo::new(move |_| {
        volume.with(|v| {
            v.as_ref()
                .and_then(DoseVolumeState::ready)
                .is_none_or(|v| v.info.units.is_absolute())
        })
    });
    let colormap = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.colormap)));
    let instance = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.instance.clone())));
    let visible = Memo::new(move |_| display.with(|d| d.as_ref().is_some_and(|d| d.visible)));
    // A dose error (Dose Type ERROR): signed differences, shown about 0.
    let error = Memo::new(move |_| display.with(|d| d.as_ref().is_some_and(|d| d.error)));
    let band_pct = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.band_pct)));
    let labels = Memo::new(move |_| display.with(|d| d.as_ref().is_some_and(|d| d.labels)));
    let shown_levels = Memo::new(move |_| {
        display.with(|d| d.as_ref().map(|d| d.levels.clone()).unwrap_or_default())
    });
    let act = move |action: DoseAction| on_action.run(action);
    let edit = move |f: &dyn Fn(&mut DoseDisplay)| {
        display.update(|d| {
            if let Some(d) = d {
                f(d);
            }
        });
    };
    let gy = move || reference.with(|r| r.as_ref().map(|r| r.gy));
    let unit_text = move || match unit.get() {
        DoseUnitChoice::Gy => "Gy",
        DoseUnitChoice::MilliGy => "mGy",
        DoseUnitChoice::Percent => "%",
    };
    // The reference is a dose: in mGy when the doses are, else in Gy.
    let reference_unit = move || match unit.get() {
        DoseUnitChoice::MilliGy => DoseUnitChoice::MilliGy,
        _ => DoseUnitChoice::Gy,
    };
    let window = move || window.get();
    let set_window = move |shown: (f64, f64)| on_window.run(shown);
    // A window given in % of the reference, in the unit shown.
    let shown_of_pct = move |(lo, hi): (f64, f64)| match (unit.get_untracked().factor(), gy()) {
        (None, _) => Some((lo, hi)),
        (Some(f), Some(r)) => Some((r * lo / 100.0 * f, r * hi / 100.0 * f)),
        (Some(_), None) => None,
    };
    let level_value = move |percent: f64| match (unit.get().factor(), gy()) {
        (Some(f), Some(r)) => format!("{:.2}", r * percent / 100.0 * f),
        _ => format_percent(percent),
    };
    // The dose's opacity: of the wash, and in 3D of the isosurfaces too.
    let opacity_slider = move || {
        view! {
            <label class="pet-row">
                <span>{tr("Opacité")}</span>
                <input
                    type="range"
                    min="0"
                    max="1"
                    step="0.05"
                    data-testid="dose-opacity"
                    prop:value=move || display.with(|d| d.as_ref().map(|d| d.opacity.to_string()).unwrap_or_default())
                    on:input=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                            edit(&|d| d.opacity = v.clamp(0.0, 1.0));
                        }
                    }
                />
            </label>
        }
    };
    // In 3D, the visible levels beyond the 8 shells (`isosurfaces_dropped`).
    let levels_dropped_3d = move || -> Option<String> {
        if !vrt {
            return None;
        }
        let r = gy()?;
        levels_dropped_text(display.with(|d| d.as_ref().map_or(0, |d| isosurfaces_dropped(d, r))))
    };
    // Nothing to overlay in the cell, and no dose shown: only a hint.
    let nothing = Memo::new(move |_| {
        display.with(Option::is_none) && !own_dose.get() && available.with(Vec::is_empty)
    });
    view! {
        <section class="segmentation-panel pet-panel dose-panel" data-testid="dose-panel" aria-label=move || tr("Dose")>
            <h2>{move || tr("Dose")}</h2>
            {move || if nothing.get() {
                view! {
                    <p class="rt-empty" data-testid="dose-empty">
                        {move || tr("Aucune dose ne peut être superposée à la série de la case active : double-cliquer une série RTDOSE pour l'ouvrir.")}
                    </p>
                }
                .into_any()
            } else {
                view! {
                    <div class="pet-menu dose-menu pet-menu-panel" data-testid="dose-menu">
                        {move || (mode.get() != Some(DoseMode::Alone)).then(|| view! {
                            <ul class="pet-options">
                                // « Aucune » only while no dose is shown: an
                                // overlaid dose is hidden with its eye. In a 3D
                                // cell it stays: it removes the dose.
                                {move || (vrt || mode.get().is_none()).then(|| view! {
                                    <li>
                                        <button
                                            type="button"
                                            class="pr-option"
                                            class:applied=move || mode.get().is_none()
                                            data-testid="dose-option-none"
                                            on:click=move |_| act(DoseAction::Choose(None))
                                        >
                                            {tr("Aucune")}
                                        </button>
                                    </li>
                                })}
                                <For each=move || available.get() key=|s| s.series_uid.clone() let:s>
                                    {
                                        let uid = s.series_uid.clone();
                                        let is_applied = {
                                            let uid = uid.clone();
                                            Memo::new(move |_| applied.with(|a| a.as_deref() == Some(uid.as_str())))
                                        };
                                        let eye_label = move || {
                                            hinted(if visible.get() { "Masquer la dose" } else { "Afficher la dose" }, KeyAction::Overlays)
                                        };
                                        let label = if s.description.is_empty() { tr("Dose").to_owned() } else { s.description.clone() };
                                        let meta = option_meta(s.series_number, s.num_instances);
                                        view! {
                                            <li class="pet-option-row">
                                                <button
                                                    type="button"
                                                    class="pr-option"
                                                    class:applied=is_applied
                                                    data-testid="dose-option"
                                                    data-series=uid.clone()
                                                    on:click=move |_| act(DoseAction::Choose(Some(uid.clone())))
                                                >
                                                    <span class="pr-option-label">{label}</span>
                                                    <span class="pr-option-meta">{meta}</span>
                                                </button>
                                                // Shows or hides the dose over the anatomical series.
                                                {move || is_applied.get().then(|| view! {
                                                    <button
                                                        type="button"
                                                        class="icon pet-eye"
                                                        data-testid="dose-visible"
                                                        aria-pressed=move || visible.get().to_string()
                                                        title=eye_label
                                                        aria-label=eye_label
                                                        on:click=move |_| {
                                                            let shown = !visible.get_untracked();
                                                            edit(&|d| d.visible = shown);
                                                        }
                                                    >
                                                        {eye_icon(visible.into())}
                                                    </button>
                                                })}
                                            </li>
                                        }
                                    }
                                </For>
                            </ul>
                        })}
                        {move || mode.get().map(|_| view! {
                            <div class="pet-settings">
                                {move || error.get().then(|| view! {
                                    <div class="dose-error-note" data-testid="dose-error-note" role="note">
                                        <strong>{tr("Carte d'écart de dose")}</strong>
                                        <span>{tr("Différence signée entre deux doses (Dose Type ERROR), pas une dose délivrée : ni prescription, ni analyse dose-volume.")}</span>
                                        <span class="dose-error-key">
                                            <span class="dose-error-chip under"></span>
                                            {tr("sous-dosage")}
                                            <span class="dose-error-chip over"></span>
                                            {tr("surdosage")}
                                        </span>
                                    </div>
                                })}
                                {move || (instances.with(Vec::len) > 1).then(|| view! {
                                    <label class="pet-row">
                                        <span>{tr("Instance")}</span>
                                        <select
                                            data-testid="dose-instance"
                                            on:change=move |ev| act(DoseAction::Instance(event_target_value(&ev)))
                                        >
                                            {move || instances.get().into_iter().map(|info| {
                                                let sop = info.sop_uid.clone();
                                                view! {
                                                    <option
                                                        value=info.sop_uid.clone()
                                                        prop:selected=move || instance.with(|i| i.as_deref() == Some(sop.as_str()))
                                                    >
                                                        {instance_label(&info)}
                                                    </option>
                                                }
                                            }).collect_view()}
                                        </select>
                                    </label>
                                })}
                                <div class="pet-row">
                                    <button
                                        type="button"
                                        class="pet-preset"
                                        class:active=move || style.get() == Some(DoseStyle::Wash)
                                        data-testid="dose-style-wash"
                                        on:click=move |_| edit(&|d| d.style = DoseStyle::Wash)
                                    >
                                        {if vrt { tr("Lavis (MIP)") } else { tr("Carte") }}
                                    </button>
                                    <button
                                        type="button"
                                        class="pet-preset"
                                        class:active=move || style.get() == Some(DoseStyle::Lines)
                                        data-testid="dose-style-lines"
                                        on:click=move |_| edit(&|d| d.style = DoseStyle::Lines)
                                    >
                                        {if vrt { tr("Isosurfaces") } else { tr("Isodoses") }}
                                    </button>
                                    <span class="dose-hint">{move || crate::preferences::with_keymap(|k| k.hint(KeyAction::DoseStyle)).map(|h| format!("({h})"))}</span>
                                </div>
                                <label class="pet-row">
                                    <span>{tr("Unité")}</span>
                                    <select
                                        data-testid="dose-unit"
                                        on:change=move |ev| {
                                            if let Some(unit) = DoseUnitChoice::from_key(&event_target_value(&ev)) {
                                                edit(&|d| {
                                                    d.unit = unit;
                                                    d.unit_auto = false;
                                                });
                                            }
                                        }
                                    >
                                        <option value="gy" prop:selected=move || unit.get() == DoseUnitChoice::Gy>"Gy"</option>
                                        // A relative dose has no milligray.
                                        {move || absolute.get().then(|| view! {
                                            <option value="mgy" prop:selected=move || chosen_unit.get() == DoseUnitChoice::MilliGy>"mGy"</option>
                                        })}
                                        <option value="percent" prop:selected=move || unit.get() == DoseUnitChoice::Percent>{tr("% de la référence")}</option>
                                    </select>
                                </label>
                                <div class="pet-row">
                                    <span>{tr("Référence")}</span>
                                    <input
                                        type="number"
                                        step="any"
                                        min="0"
                                        data-testid="dose-reference"
                                        aria-label=tr("Dose de référence (Gy)")
                                        prop:value=move || gy().map(|r| dose_attr(r * reference_unit().dose_factor())).unwrap_or_default()
                                        on:change=move |ev| {
                                            if let Ok(v) = event_target_value(&ev).parse::<f64>()
                                                && v.is_finite() && v > 0.0
                                            {
                                                let gy = v / reference_unit().dose_factor();
                                                edit(&|d| d.reference = Some(gy));
                                            }
                                        }
                                    />
                                    <span data-testid="dose-reference-unit">{move || if reference_unit() == DoseUnitChoice::MilliGy { "mGy" } else { "Gy" }}</span>
                                    <button
                                        type="button"
                                        class="pet-preset"
                                        data-testid="dose-reference-auto"
                                        on:click=move |_| edit(&|d| d.reference = None)
                                    >
                                        {tr("Auto")}
                                    </button>
                                </div>
                                <p class="dose-reference-source" data-testid="dose-reference-source">
                                    {move || match reference.get() {
                                        Some(r) => source_text(&r.source),
                                        None => match plan.get() {
                                            Some(PlanState::Loading) => tr("lecture du plan…").to_owned(),
                                            _ => tr("en attente de la dose").to_owned(),
                                        },
                                    }}
                                </p>
                                {move || match plan.get() {
                                    Some(PlanState::Ready(p)) if p.targets().len() > 1 => {
                                        let list = p.targets().iter().map(|t| format!("{t:.2} Gy")).collect::<Vec<_>>().join(", ");
                                        Some(view! {
                                            <p class="pet-status-line">{trf("Prescriptions du plan : {l}", &[("l", list)])}</p>
                                        })
                                    }
                                    _ => None,
                                }}
                                {move || (style.get() == Some(DoseStyle::Wash)).then(|| view! {
                                    <label class="pet-row">
                                        <span>{tr("Table de couleurs")}</span>
                                        <select
                                            data-testid="dose-colormap"
                                            on:change=move |ev| {
                                                if let Some(c) = Colormap::from_key(&event_target_value(&ev)) {
                                                    edit(&|d| d.colormap = c);
                                                }
                                            }
                                        >
                                            {move || {
                                                let tables: &[Colormap] = if error.get() { &Colormap::SIGNED } else { &Colormap::ALL };
                                                tables.iter().copied().map(|c| view! {
                                                    <option value=c.key() prop:selected=move || colormap.get() == Some(c)>{colormap_name(c)}</option>
                                                }).collect_view()
                                            }}
                                        </select>
                                    </label>
                                    <div class="pet-row">
                                        <span>{tr("Fenêtre")}</span>
                                        <input
                                            type="number"
                                            step="any"
                                            data-testid="dose-lower"
                                            aria-label=tr("Seuil bas")
                                            prop:value=move || window().map(|w| dose_attr(w.0)).unwrap_or_default()
                                            on:change=move |ev| {
                                                if let (Ok(v), Some((_, upper))) = (event_target_value(&ev).parse::<f64>(), window())
                                                    && v < upper
                                                {
                                                    set_window((v, upper));
                                                }
                                            }
                                        />
                                        <span>"–"</span>
                                        <input
                                            type="number"
                                            step="any"
                                            data-testid="dose-upper"
                                            aria-label=tr("Borne haute")
                                            prop:value=move || window().map(|w| dose_attr(w.1)).unwrap_or_default()
                                            on:change=move |ev| {
                                                if let (Ok(v), Some((lower, _))) = (event_target_value(&ev).parse::<f64>(), window())
                                                    && v > lower
                                                {
                                                    set_window((lower, v));
                                                }
                                            }
                                        />
                                        <span>{unit_text}</span>
                                    </div>
                                    <div class="pet-row pet-presets">
                                        <span>"%"</span>
                                        {move || {
                                            let presets: &[(f64, f64)] = if error.get() { &ERROR_WINDOW_PRESETS_PCT } else { &WINDOW_PRESETS_PCT };
                                            presets.iter().copied().map(|(lo, hi)| view! {
                                                <button
                                                    type="button"
                                                    class="pet-preset"
                                                    data-testid="dose-preset"
                                                    data-lower=format_percent(lo)
                                                    data-upper=format_percent(hi)
                                                    on:click=move |_| {
                                                        if let Some(shown) = shown_of_pct((lo, hi)) {
                                                            set_window(shown);
                                                        }
                                                    }
                                                >
                                                    {if lo == -hi {
                                                        format!("±{}", format_percent(hi))
                                                    } else {
                                                        format!("{}–{}", format_percent(lo), format_percent(hi))
                                                    }}
                                                </button>
                                            }).collect_view()
                                        }}
                                    </div>
                                    // The differences hidden in the wash of a dose
                                    // error (overlaid): |error| at or below it.
                                    {move || (error.get() && !own_dose.get()).then(|| view! {
                                        <div class="pet-row">
                                            <span>{tr("Masquer |écart| ≤")}</span>
                                            <input
                                                type="number"
                                                step="any"
                                                min="0"
                                                data-testid="dose-band"
                                                aria-label=tr("Écart masqué")
                                                prop:value=move || match (unit.get().factor(), gy(), band_pct.get()) {
                                                    (Some(f), Some(r), Some(b)) => dose_attr(r * b / 100.0 * f),
                                                    (_, _, Some(b)) => format_percent(b),
                                                    _ => String::new(),
                                                }
                                                on:change=move |ev| {
                                                    if let Ok(v) = event_target_value(&ev).parse::<f64>()
                                                        && v.is_finite() && v >= 0.0
                                                    {
                                                        let Some(pct) = percent_of_shown(v, unit.get_untracked(), gy().unwrap_or(0.0)) else {
                                                            return;
                                                        };
                                                        edit(&|d| d.band_pct = pct);
                                                    }
                                                }
                                            />
                                            <span>{unit_text}</span>
                                        </div>
                                    })}
                                    {move || (vrt && error.get()).then(|| view! {
                                        <p class="pet-status-line" data-testid="dose-error-mip-note">
                                            {tr("En 3D, la MIP d'un écart ne montre que les surdosages ; les isosurfaces montrent les deux signes.")}
                                        </p>
                                    })}
                                    {opacity_slider()}
                                })}
                                {move || (style.get() == Some(DoseStyle::Lines)).then(|| view! {
                                    // The isosurfaces' opacity in 3D (a shell at
                                    // half of it).
                                    {vrt.then(opacity_slider)}
                                    {move || levels_dropped_3d().map(|text| view! {
                                        <p class="pet-status-line" data-testid="dose-3d-levels-dropped">{text}</p>
                                    })}
                                    // The level written on each line (2D).
                                    {(!vrt).then(|| view! {
                                        <label class="pet-row">
                                            <input
                                                type="checkbox"
                                                data-testid="dose-line-labels"
                                                prop:checked=move || labels.get()
                                                on:change=move |ev| {
                                                    let on = event_target_checked(&ev);
                                                    edit(&|d| d.labels = on);
                                                }
                                            />
                                            <span>{tr("Niveau sur chaque ligne")}</span>
                                        </label>
                                    })}
                                    <div class="dose-levels">
                                        {move || shown_levels.get().into_iter().enumerate().map(|(i, level)| {
                                            // A dose error's level is drawn on both sides.
                                            let swatch = |[r, g, b]: [u8; 3]| view! {
                                                <span class="isodose-swatch" style=format!("background: rgb({r}, {g}, {b})")></span>
                                            };
                                            let swatches = if error.get_untracked() {
                                                view! {
                                                    {swatch(error_color(level.percent))}
                                                    {swatch(error_color(-level.percent))}
                                                    <span class="dose-level-sign">"±"</span>
                                                }
                                                .into_any()
                                            } else {
                                                swatch(isodose_color(level.percent)).into_any()
                                            };
                                            view! {
                                                <div class="pet-row dose-level" data-testid="dose-level" data-level=format_percent(level.percent)>
                                                    <input
                                                        type="checkbox"
                                                        data-testid="dose-level-visible"
                                                        prop:checked=level.visible
                                                        on:change=move |ev| {
                                                            let shown = event_target_checked(&ev);
                                                            edit(&|d| if let Some(l) = d.levels.get_mut(i) { l.visible = shown; });
                                                        }
                                                    />
                                                    {swatches}
                                                    <input
                                                        type="number"
                                                        step="any"
                                                        min="0"
                                                        data-testid="dose-level-value"
                                                        prop:value=move || level_value(level.percent)
                                                        on:change=move |ev| {
                                                            if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                                                let (u, r) = (unit.get_untracked(), gy().unwrap_or(0.0));
                                                                edit(&|d| {
                                                                    if set_level_from_input(&mut d.levels, i, v, u, r) {
                                                                        d.levels.sort_by(|a, b| b.percent.total_cmp(&a.percent));
                                                                    }
                                                                });
                                                            }
                                                        }
                                                    />
                                                    <span>{unit_text}</span>
                                                    <button
                                                        type="button"
                                                        class="pet-preset"
                                                        data-testid="dose-level-remove"
                                                        aria-label=tr("Retirer le niveau")
                                                        on:click=move |_| edit(&|d| if i < d.levels.len() { d.levels.remove(i); })
                                                    >
                                                        "×"
                                                    </button>
                                                </div>
                                            }
                                        }).collect_view()}
                                        <div class="pet-row">
                                            <input
                                                type="number"
                                                step="any"
                                                min="0"
                                                data-testid="dose-level-new"
                                                aria-label=tr("Nouveau niveau")
                                                on:change=move |ev| {
                                                    if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                                        let percent = match (unit.get_untracked().factor(), gy()) {
                                                            (Some(f), Some(r)) if r > 0.0 => v / f * 100.0 / r,
                                                            _ => v,
                                                        };
                                                        edit(&|d| { add_level(&mut d.levels, percent); });
                                                    }
                                                }
                                            />
                                            <span>{unit_text}</span>
                                            <span class="dose-hint">{tr("Entrée pour ajouter")}</span>
                                        </div>
                                        <div class="pet-row pet-presets">
                                            {move || (if error.get() {
                                                vec![
                                                    ("error", "±75/50/25 %".to_owned(), &PRESET_ERROR[..]),
                                                    ("error-fine", "±20/10/5 %".to_owned(), &PRESET_ERROR_FINE[..]),
                                                ]
                                            } else {
                                                vec![
                                                    ("standard", tr("Standard").to_owned(), &PRESET_STANDARD[..]),
                                                    ("high", tr("Haute dose").to_owned(), &PRESET_HIGH[..]),
                                                    ("low", tr("Basse dose").to_owned(), &PRESET_LOW[..]),
                                                ]
                                            }).into_iter().map(|(key, name, preset)| view! {
                                                <button
                                                    type="button"
                                                    class="pet-preset"
                                                    data-testid="dose-levels-preset"
                                                    data-preset=key
                                                    on:click=move |_| edit(&|d| d.levels = levels(preset))
                                                >
                                                    {name}
                                                </button>
                                            }).collect_view()}
                                        </div>
                                    </div>
                                })}
                            </div>
                        })}
                        {move || mode.get().map(|_| view! {
                            <DoseAnalysis
                                ready=Signal::derive(move || volume.with(|v| v.as_ref().is_some_and(|v| v.ready().is_some())))
                                error=Signal::from(error)
                                file_dvh=file_dvh
                                structure_sets=structure_sets
                                status=analysis_status
                                on_action=on_action
                            />
                        })}
                        {move || {
                            let status = volume.get().and_then(|v| match v {
                                DoseVolumeState::Loading { loaded, total } => Some(trf(
                                    "Chargement de la dose : {n} / {t}",
                                    &[("n", loaded.to_string()), ("t", total.to_string())],
                                )),
                                DoseVolumeState::Failed(e) => Some(trf("Dose indisponible : {e}", &[("e", e)])),
                                DoseVolumeState::Ready(_) => None,
                            });
                            status.map(|s| view! { <p class="pet-status-line">{s}</p> })
                        }}
                        {move || volume.get().and_then(|v| v.ready().cloned()).map(|v| {
                            let info = &v.info;
                            let units = info.units.label();
                            // A dose error: its largest underdose and overdose.
                            let extent = if v.is_error() {
                                (
                                    tr("Écart min / max"),
                                    format!("{} / {} {units}", format_signed(v.minimum), format_signed(v.maximum)),
                                )
                            } else {
                                (tr("Maximum"), format!("{:.2} {units}", v.maximum))
                            };
                            let rows = [
                                (tr("Sommation"), summation_text(&info.summation)),
                                (tr("Type"), dose_type_text(&info.dose_type)),
                                (tr("Unités"), units.clone()),
                                (tr("Grille"), format!("{} × {} × {}", info.cols, info.rows, info.frames)),
                                extent,
                            ];
                            view! {
                                <dl class="pet-suv" data-testid="dose-info">
                                    {rows.into_iter().map(|(k, v)| view! { <dt>{k}</dt><dd>{v}</dd> }).collect_view()}
                                </dl>
                            }
                        })}
                    </div>
                }
                .into_any()
            }}
        </section>
    }
}

/// « Analyse » block of the « Dose » tab: the DVHs of the RT Dose, the dose
/// per structure and the DVHs of a loaded structure set of its frame of
/// reference (without one, the buttons open the structure set the dose or
/// its plan references).
#[component]
fn DoseAnalysis(
    /// The dose volume is built.
    ready: Signal<bool>,
    /// A dose error: no dose per structure nor computed DVH (they read
    /// doses, never signed differences), said.
    error: Signal<bool>,
    file_dvh: Signal<bool>,
    structure_sets: Signal<Vec<(String, String)>>,
    status: Signal<Option<String>>,
    on_action: Callback<DoseAction>,
) -> impl IntoView {
    let chosen = RwSignal::new(None::<String>);
    // The chosen structure set if still loaded, else the first one.
    let set = Memo::new(move |_| {
        structure_sets.with(|sets| {
            chosen
                .get()
                .filter(|c| sets.iter().any(|(sop, _)| sop == c))
                .or_else(|| sets.first().map(|(sop, _)| sop.clone()))
        })
    });
    let run =
        move |make: fn(Option<String>) -> DoseAction| on_action.run(make(set.get_untracked()));
    view! {
        <div class="dose-analysis" data-testid="dose-analysis">
            <h3 class="dose-analysis-title">{move || tr("Analyse")}</h3>
            {move || file_dvh.get().then(|| view! {
                <div class="pet-row">
                    <button
                        type="button"
                        class="pet-preset"
                        data-testid="dose-file-dvh"
                        title=move || tr("Histogrammes dose-volume enregistrés dans le RTDOSE")
                        on:click=move |_| on_action.run(DoseAction::FileDvh)
                    >
                        {move || tr("HDV du fichier")}
                    </button>
                </div>
            })}
            {move || error.get().then(|| view! {
                <p class="pet-status-line" data-testid="dose-error-no-analysis">
                    {move || tr("Pas de dose par structure ni d'HDV calculé sur une carte d'écart de dose.")}
                </p>
            })}
            {move || (!error.get()).then(|| {
                let sets = structure_sets.get();
                let several = sets.len() > 1;
                view! {
                    {several.then(|| view! {
                        <label class="pet-row">
                            <span>{move || tr("Structures")}</span>
                            <select
                                data-testid="dose-structure-set"
                                on:change=move |ev| chosen.set(Some(event_target_value(&ev)))
                            >
                                {sets.iter().map(|(sop, name)| {
                                    let sop_value = sop.clone();
                                    let sop_selected = sop.clone();
                                    view! {
                                        <option value=sop_value prop:selected=move || set.get().as_deref() == Some(sop_selected.as_str())>
                                            {name.clone()}
                                        </option>
                                    }
                                }).collect_view()}
                            </select>
                        </label>
                    })}
                    <div class="pet-row">
                        <button
                            type="button"
                            class="pet-preset"
                            data-testid="dose-per-structure"
                            disabled=move || !ready.get()
                            on:click=move |_| run(DoseAction::PerStructure)
                        >
                            {move || tr("Dose par structure")}
                        </button>
                        <button
                            type="button"
                            class="pet-preset"
                            data-testid="dose-compute-dvh"
                            disabled=move || !ready.get()
                            on:click=move |_| run(DoseAction::ComputeDvh)
                        >
                            {move || tr("Calculer l'HDV")}
                        </button>
                    </div>
                }
                .into_any()
            })}
            {move || status.get().map(|text| view! {
                <p class="pet-status-line" data-testid="dose-analysis-status">{text}</p>
            })}
        </div>
    }
}

/// The « Dose » tab when the active cell shows no series of images.
#[component]
pub fn DosePanelEmpty() -> impl IntoView {
    view! {
        <section class="segmentation-panel pet-panel dose-panel" data-testid="dose-panel" aria-label=move || tr("Dose")>
            <h2>{move || tr("Dose")}</h2>
            <p class="rt-empty" data-testid="dose-empty">
                {move || tr("La case active ne montre pas de série d'images.")}
            </p>
        </section>
    }
}
