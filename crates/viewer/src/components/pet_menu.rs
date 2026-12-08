//! The « TEP » tab of the right panel: which PET series to fuse (or none), colour
//! table, window, opacity, visibility, PET alone or fused, and what the SUV
//! is computed from (or why it is not shown).

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::image::{VoiFunction, VoiWindow};
use oxideviewer_core::pet::{PetInfo, PetScale, SuvFactor, SuvUnavailable, is_pet};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::SeriesSummary;

use crate::components::icons::eye_icon;
use crate::components::viewport::ViewState;
use crate::fusion::{
    PetDisplay, PetMode, PetVolumeState, SUV_PRESETS, fusion_window, scale_attr, scale_label,
    suv_text, unavailable_text, voi_bounds,
};
use crate::i18n::{tr, trf};
use crate::keymap::{KeyAction, hinted};
use crate::vrt::{PetRender, VrtState, pet_threshold, suv_unavailable_hint};

/// What the menu asks the workspace to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PetAction {
    /// Fuse this PET series onto the cell's series, or remove the fusion.
    Choose(Option<String>),
    /// Show the PET series alone in the cell.
    Alone,
    /// Fuse it back onto its anatomical series.
    Fuse,
}

/// Name of a colour table.
pub fn colormap_name(c: Colormap) -> &'static str {
    match c {
        Colormap::HotIron => tr("Fer chaud"),
        Colormap::Rainbow => tr("Arc-en-ciel"),
        Colormap::Grey => tr("Gris"),
        Colormap::GreyInverted => tr("Gris inversé"),
        Colormap::Diverging => tr("Bleu – rouge (écart)"),
    }
}

/// « Série 3 · 32 images », without the parts the server did not give.
pub fn option_meta(series_number: Option<i32>, images: Option<u32>) -> String {
    let mut parts = Vec::new();
    if let Some(n) = series_number {
        parts.push(trf("Série {n}", &[("n", n.to_string())]));
    }
    if let Some(i) = images {
        parts.push(trf("{i} images", &[("i", i.to_string())]));
    }
    parts.join(" · ")
}

/// What the PET shown in a viewport says about its values.
#[derive(Debug, Clone, PartialEq)]
pub struct PetFacts {
    pub info: PetInfo,
    pub scale: PetScale,
    pub suv: Result<SuvFactor, SuvUnavailable>,
}

/// What the viewport and the « TEP » tab derive from a cell's PET: the
/// shown PET's facts, its window in the unit shown and how to set it.
#[derive(Clone, Copy)]
pub struct PetControls {
    /// The shown series is a PET (shown alone): what its metadata says.
    pub own_pet: Memo<Option<PetFacts>>,
    /// A PET fused over the shown (anatomical) series, and its volume.
    pub fusion: Memo<Option<(PetDisplay, PetVolumeState)>>,
    /// What the shown PET's metadata says: the fused volume's, or the stack's.
    pub facts: Signal<Option<PetFacts>>,
    /// Window of the shown PET, in the unit shown.
    pub window: Signal<Option<(f64, f64)>>,
    /// Sets the window of the shown PET, given in the unit shown.
    pub set_window: Callback<(f64, f64)>,
}

impl PetControls {
    /// The controls of a cell showing `stack`, whose PET is `pet` (fused
    /// volume `pet_volume`) and view state `state`.
    pub fn new(
        stack: Signal<Option<Arc<ImageStack>>>,
        pet: RwSignal<Option<PetDisplay>>,
        pet_volume: Signal<Option<PetVolumeState>>,
        state: RwSignal<ViewState>,
    ) -> Self {
        let own_pet = Memo::new(move |_| -> Option<PetFacts> {
            let stack = stack.get()?;
            if !is_pet(stack.instances.first()?) {
                return None;
            }
            let info = PetInfo::from_instances(&stack.instances);
            let (scale, suv) = PetScale::of(&info);
            Some(PetFacts { info, scale, suv })
        });
        let fusion = Memo::new(move |_| -> Option<(PetDisplay, PetVolumeState)> {
            let d = pet.get().filter(|d| d.mode == PetMode::Fusion)?;
            if own_pet.with(Option::is_some) {
                return None;
            }
            Some((d, pet_volume.get()?))
        });
        let facts = Signal::derive(move || -> Option<PetFacts> {
            if let Some(f) = own_pet.get() {
                return Some(f);
            }
            let (_, volume) = fusion.get()?;
            let v = volume.ready()?;
            Some(PetFacts {
                info: v.info.clone(),
                scale: v.scale.clone(),
                suv: v.suv.clone(),
            })
        });
        let window = Signal::derive(move || -> Option<(f64, f64)> {
            if let Some(f) = own_pet.get() {
                let (lo, hi) = voi_bounds(&state.with(|s| s.voi)?);
                return Some((f.scale.to_display(lo), f.scale.to_display(hi)));
            }
            let (d, volume) = fusion.get()?;
            let v = volume.ready()?;
            let (lo, hi) = fusion_window(&d, v);
            Some((v.scale.to_display(lo), v.scale.to_display(hi)))
        });
        let set_window = Callback::new(move |(lo, hi): (f64, f64)| {
            if let Some(f) = own_pet.get_untracked() {
                let (lo, hi) = (f.scale.from_display(lo), f.scale.from_display(hi));
                state.update(|s| {
                    s.voi = Some(VoiWindow {
                        center: (lo + hi) / 2.0,
                        width: hi - lo,
                        function: VoiFunction::LinearExact,
                    });
                    s.user_voi = true;
                });
                return;
            }
            if let Some((_, volume)) = fusion.get_untracked()
                && let Some(v) = volume.ready()
            {
                let window = (v.scale.from_display(lo), v.scale.from_display(hi));
                pet.update(|p| {
                    if let Some(p) = p {
                        p.window = Some(window);
                    }
                });
            }
        });
        PetControls {
            own_pet,
            fusion,
            facts,
            window,
            set_window,
        }
    }

    /// The fused volume (fusion) or nothing (PET alone).
    pub fn volume(self) -> Signal<Option<PetVolumeState>> {
        let fusion = self.fusion;
        Signal::derive(move || fusion.with(|f| f.as_ref().map(|(_, v)| v.clone())))
    }

    /// Whether the cell shows a PET, fused or alone.
    pub fn shown(self) -> bool {
        self.own_pet.with(Option::is_some) || self.fusion.with(Option::is_some)
    }
}

/// The « TEP » tab of the right panel, for the active cell: which PET series
/// to fuse (or none), colour table, window, opacity, visibility, PET alone or
/// fused, and what the SUV is computed from (or why it is not shown).
#[component]
pub fn PetPanel(
    /// PET series of the frame of reference that can be fused in the cell.
    available: Signal<Vec<SeriesSummary>>,
    /// How the cell shows its PET.
    display: RwSignal<Option<PetDisplay>>,
    /// What the cell shows of its PET.
    controls: PetControls,
    on_action: Callback<PetAction>,
    /// The state of the active cell when it is a 3D cell (`None` in 2D):
    /// the 3D of a CT or an MR, never a PET alone, so « Aucune » stays offered (it
    /// removes the PET) and nothing leads to « TEP seule » or back.
    vrt: Option<RwSignal<Option<VrtState>>>,
    /// The 3D cell shows a dose: a PET chosen replaces it (one functional
    /// overlay per 3D cell), which the tab says.
    #[prop(optional, into)]
    dose_in_3d: Signal<bool>,
) -> impl IntoView {
    let in_3d = vrt.is_some();
    // The 3D cell shows an MR: its hint names the MR, not the CT.
    let base_is_mr = move || {
        vrt.is_some_and(|v| {
            v.with(|s| {
                s.as_ref()
                    .is_some_and(|s| s.modality == oxideviewer_core::vrt::Modality3d::Mr)
            })
        })
    };
    let replaces_dose = Memo::new(move |_| in_3d && dose_in_3d.get());
    let PetControls {
        facts,
        window,
        set_window: on_window,
        ..
    } = controls;
    let volume = controls.volume();
    // Memos of the parts the structure depends on: the opacity slider must
    // not be rebuilt (and dropped from under the pointer) while it is dragged.
    let applied = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.pet_series.clone())));
    let mode = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.mode)));
    let has_base =
        Memo::new(move |_| display.with(|d| d.as_ref().is_some_and(|d| d.base.is_some())));
    let act = move |action: PetAction| on_action.run(action);
    let edit = move |f: &dyn Fn(&mut PetDisplay)| {
        display.update(|d| {
            if let Some(d) = d {
                f(d);
            }
        });
    };
    let suv = move || facts.with(|f| f.as_ref().is_some_and(|f| f.suv.is_ok()));
    let visible = Memo::new(move |_| display.with(|d| d.as_ref().is_some_and(|d| d.visible)));
    let colormap = Memo::new(move |_| display.with(|d| d.as_ref().map(|d| d.colormap)));
    // The « Rendu 3D » group of a 3D cell: each control follows a memo of its
    // part of the state, so that neither the window nor the threshold being
    // dragged rebuilds the tab.
    let render = Memo::new(move |_| vrt.and_then(|v| v.with(|s| s.as_ref().map(|s| s.pet_render))));
    let threshold = Memo::new(move |_| -> Option<f64> {
        let state = vrt?;
        let d = display.get()?;
        let volume = volume.get()?;
        let v = volume.ready()?;
        state.with(|s| {
            let s = s.as_ref()?;
            Some(v.scale.to_display(pet_threshold(&d, v, s)))
        })
    });
    let bounds = Memo::new(move |_| window.get());
    let set_render = move |r: PetRender| {
        if let Some(vrt) = vrt {
            vrt.update(|s| {
                if let Some(s) = s {
                    s.pet_render = r;
                }
            });
        }
    };
    let set_threshold = move |shown: Option<f64>| {
        let Some(vrt) = vrt else { return };
        let value = match shown {
            None => None,
            Some(shown) => {
                let Some(v) = volume.get_untracked().and_then(|v| v.ready().cloned()) else {
                    return;
                };
                Some(v.scale.from_display(shown))
            }
        };
        vrt.update(|s| {
            if let Some(s) = s {
                s.pet_threshold = value;
            }
        });
    };
    let render_button = move |r: PetRender, testid: &'static str, label: &'static str| {
        view! {
            <button
                type="button"
                class="pet-preset"
                class:active=move || render.get() == Some(r)
                data-testid=testid
                aria-pressed=move || (render.get() == Some(r)).to_string()
                on:click=move |_| set_render(r)
            >
                {move || tr(label)}
            </button>
        }
    };
    // Nothing to fuse in the cell, and no PET shown: only a hint.
    let nothing = Memo::new(move |_| {
        display.with(Option::is_none) && !controls.shown() && available.with(Vec::is_empty)
    });
    view! {
        <section class="segmentation-panel pet-panel" data-testid="pet-panel" aria-label=move || tr("TEP")>
            <h2>{move || tr("TEP")}</h2>
            {move || if nothing.get() {
                view! {
                    <p class="rt-empty" data-testid="pet-empty">
                        {move || tr("Aucune TEP ne peut être fusionnée sur la série de la case active : double-cliquer une série TEP pour l'ouvrir.")}
                    </p>
                }
                .into_any()
            } else {
                view! {
                    <div class="pet-menu pet-menu-panel" data-testid="pet-menu">
                        {move || (mode.get() != Some(PetMode::Alone)).then(|| view! {
                            <ul class="pet-options">
                                // « Aucune » only while no PET is shown: a fused
                                // PET is hidden with its eye. In a 3D cell it
                                // stays: it removes the PET.
                                {move || (in_3d || mode.get().is_none()).then(|| view! {
                                    <li>
                                        <button
                                            type="button"
                                            class="pr-option"
                                            class:applied=move || mode.get().is_none()
                                            data-testid="pet-option-none"
                                            on:click=move |_| act(PetAction::Choose(None))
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
                                            hinted(if visible.get() { "Masquer la TEP" } else { "Afficher la TEP" }, KeyAction::Overlays)
                                        };
                                        let label = if s.description.is_empty() { tr("TEP").to_owned() } else { s.description.clone() };
                                        let meta = option_meta(s.series_number, s.num_instances);
                                        view! {
                                            <li class="pet-option-row">
                                                <button
                                                    type="button"
                                                    class="pr-option"
                                                    class:applied=is_applied
                                                    data-testid="pet-option"
                                                    data-series=uid.clone()
                                                    on:click=move |_| act(PetAction::Choose(Some(uid.clone())))
                                                >
                                                    <span class="pr-option-label">{label}</span>
                                                    <span class="pr-option-meta">{meta}</span>
                                                </button>
                                                // Shows or hides the fused PET over the anatomical series.
                                                {move || is_applied.get().then(|| view! {
                                                    <button
                                                        type="button"
                                                        class="icon pet-eye"
                                                        data-testid="pet-visible"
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
                        {move || replaces_dose.get().then(|| view! {
                            <p class="pet-status-line" data-testid="pet-replaces-dose">
                                {tr("Choisir une TEP remplace la dose (une seule carte en 3D).")}
                            </p>
                        })}
                        {move || mode.get().map(|mode| view! {
                            <div class="pet-settings">
                                <label class="pet-row">
                                    <span>{tr("Table de couleurs")}</span>
                                    <select
                                        data-testid="pet-colormap"
                                        on:change=move |ev| {
                                            if let Some(c) = Colormap::from_key(&event_target_value(&ev)) {
                                                edit(&|d| d.colormap = c);
                                            }
                                        }
                                    >
                                        {Colormap::ALL.into_iter().map(|c| view! {
                                            <option value=c.key() prop:selected=move || colormap.get() == Some(c)>{colormap_name(c)}</option>
                                        }).collect_view()}
                                    </select>
                                </label>
                                <div class="pet-row">
                                    <span>{tr("Fenêtre")}</span>
                                    <input
                                        type="number"
                                        step="any"
                                        data-testid="pet-lower"
                                        aria-label=tr("Borne basse")
                                        prop:value=move || window.get().map(|w| scale_attr(w.0)).unwrap_or_default()
                                        on:change=move |ev| {
                                            if let (Ok(v), Some((_, upper))) = (event_target_value(&ev).parse::<f64>(), window.get_untracked())
                                                && v < upper
                                            {
                                                on_window.run((v, upper));
                                            }
                                        }
                                    />
                                    <span>"–"</span>
                                    <input
                                        type="number"
                                        step="any"
                                        data-testid="pet-upper"
                                        aria-label=tr("Borne haute")
                                        prop:value=move || window.get().map(|w| scale_attr(w.1)).unwrap_or_default()
                                        on:change=move |ev| {
                                            if let (Ok(v), Some((lower, _))) = (event_target_value(&ev).parse::<f64>(), window.get_untracked())
                                                && v > lower
                                            {
                                                on_window.run((lower, v));
                                            }
                                        }
                                    />
                                </div>
                                {move || suv().then(|| view! {
                                    <div class="pet-row pet-presets">
                                        <span>"SUV"</span>
                                        {SUV_PRESETS.into_iter().map(|upper| view! {
                                            <button
                                                type="button"
                                                class="pet-preset"
                                                data-testid="pet-preset"
                                                data-upper=scale_attr(upper)
                                                on:click=move |_| on_window.run((0.0, upper))
                                            >
                                                {format!("0–{upper}")}
                                            </button>
                                        }).collect_view()}
                                    </div>
                                })}
                                {(mode == PetMode::Fusion).then(|| view! {
                                    <label class="pet-row">
                                        <span>{tr("Opacité")}</span>
                                        <input
                                            type="range"
                                            min="0"
                                            max="1"
                                            step="0.05"
                                            data-testid="pet-opacity"
                                            prop:value=move || display.with(|d| d.as_ref().map(|d| d.opacity.to_string()).unwrap_or_default())
                                            on:input=move |ev| {
                                                if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                                    edit(&|d| d.opacity = v.clamp(0.0, 1.0));
                                                }
                                            }
                                        />
                                    </label>
                                })}
                                {(mode == PetMode::Fusion && in_3d).then(|| view! {
                                    <div class="pet-3d" data-testid="pet-3d">
                                        <h3>{move || tr("Rendu 3D")}</h3>
                                        <div class="pet-row">
                                            <span>{move || tr("Rendu")}</span>
                                            <div class="pet-presets pet-row" role="group" aria-label=move || tr("Rendu 3D")>
                                                {render_button(PetRender::Mip, "pet-3d-render-mip", "MIP")}
                                                {render_button(PetRender::Volume, "pet-3d-render-volume", "Volume")}
                                            </div>
                                        </div>
                                        <label class="pet-row">
                                            <span>{move || tr("Seuil des foyers")}</span>
                                            <input
                                                type="range"
                                                step="any"
                                                data-testid="pet-3d-threshold"
                                                min=move || bounds.get().map(|b| scale_attr(b.0)).unwrap_or_default()
                                                max=move || bounds.get().map(|b| scale_attr(b.1)).unwrap_or_default()
                                                disabled=move || threshold.get().is_none()
                                                prop:value=move || threshold.get().map(scale_attr).unwrap_or_default()
                                                on:input=move |ev| {
                                                    if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                                        set_threshold(Some(v));
                                                    }
                                                }
                                            />
                                            <output data-testid="pet-3d-threshold-value">
                                                {move || threshold.get().map(scale_label).unwrap_or_default()}
                                            </output>
                                            <button
                                                type="button"
                                                class="pet-preset"
                                                data-testid="pet-3d-threshold-reset"
                                                title=move || tr("Seuil par défaut")
                                                aria-label=move || tr("Seuil par défaut")
                                                on:click=move |_| set_threshold(None)
                                            >
                                                {move || tr("Par défaut")}
                                            </button>
                                        </label>
                                        {move || facts.with(|f| f.as_ref().and_then(|f| f.suv.is_err().then(|| f.scale.unit.label()))).map(|unit| view! {
                                            <p class="pet-3d-suv-hint" data-testid="pet-3d-suv-hint">
                                                {suv_unavailable_hint(&unit)}
                                            </p>
                                        })}
                                        <p class="rt-empty" data-testid="pet-3d-hint">
                                            {move || if base_is_mr() {
                                                tr("Double-clic : foyer au-dessus du seuil, sinon l'IRM.")
                                            } else {
                                                tr("Double-clic : foyer au-dessus du seuil, sinon la CT.")
                                            }}
                                        </p>
                                    </div>
                                })}
                                {move || (mode == PetMode::Alone && has_base.get() && !in_3d).then(|| view! {
                                    <button type="button" class="pet-switch" data-testid="pet-fuse" on:click=move |_| act(PetAction::Fuse)>
                                        {move || hinted("Fusionner sur la série anatomique", KeyAction::PetAlone)}
                                    </button>
                                })}
                            </div>
                        })}
                        {move || {
                            let status = volume.get().and_then(|v| match v {
                                PetVolumeState::Loading { loaded, total } => Some(trf(
                                    "Chargement de la TEP : {n} / {t}",
                                    &[("n", loaded.to_string()), ("t", total.to_string())],
                                )),
                                PetVolumeState::Failed(e) => Some(trf("TEP indisponible : {e}", &[("e", e)])),
                                PetVolumeState::Ready(_) => None,
                            });
                            status.map(|s| view! { <p class="pet-status-line">{s}</p> })
                        }}
                        {move || facts.get().map(|f| match &f.suv {
                            Ok(factor) => view! {
                                <dl class="pet-suv" data-testid="pet-suv-info">
                                    {suv_text(factor, &f.info).into_iter().map(|(k, v)| view! {
                                        <dt>{k}</dt><dd>{v}</dd>
                                    }).collect_view()}
                                </dl>
                            }.into_any(),
                            Err(reason) => view! {
                                <p class="pet-suv-unavailable" data-testid="pet-suv-unavailable">
                                    {trf("SUV indisponible : {r}", &[("r", unavailable_text(reason))])}
                                    <br />
                                    {trf("Valeurs en {u}", &[("u", f.scale.unit.label())])}
                                </p>
                            }.into_any(),
                        })}
                    </div>
                }
                .into_any()
            }}
        </section>
    }
}

/// The « TEP » tab when the active cell shows no series of images.
#[component]
pub fn PetPanelEmpty() -> impl IntoView {
    view! {
        <section class="segmentation-panel pet-panel" data-testid="pet-panel" aria-label=move || tr("TEP")>
            <h2>{move || tr("TEP")}</h2>
            <p class="rt-empty" data-testid="pet-empty">
                {move || tr("La case active ne montre pas de série d'images.")}
            </p>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_meta_leaves_out_what_is_unknown() {
        // The messages checked are the French source texts.
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        assert_eq!(option_meta(Some(3), Some(32)), "Série 3 · 32 images");
        assert_eq!(option_meta(Some(3), None), "Série 3");
        assert_eq!(option_meta(None, None), "");
    }
}
