//! « Activité dans les segments (TEP) » of the Segmentation tab: for each segment of a
//! segmentation made on a PET (fused in the panel's cell, or shown alone), its volume, SUVmax
//! and SUVmean, the activity it holds and its share of the injected activity, then an estimate
//! of the absorbed dose with the radionuclide, the biological half-life and the density the
//! reader can change (`crate::pet_activity`, `core::dosimetry`).

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::dosimetry::{self, RADIONUCLIDES, segment_activities};
use oxideviewer_core::pet::{PetInfo, PetScale};
use oxideviewer_core::vrt::mask::native_grid;

use crate::data::{DecodedFrame, SeriesStore};
use crate::i18n::{lang, tr, trf};
use crate::pet_activity::{
    ActivityReport, DosimetrySettings, NoDose, activity_parts, decimals, dose_parts,
    half_life_parts, report,
};
use crate::segment_metrics::number_text;

/// What the block shows of one segmentation.
#[derive(Debug, Clone, PartialEq)]
enum LayerActivity {
    Ready(Box<ActivityReport>),
    /// A labelled slice whose PET image is not decoded yet.
    Pending,
}

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// `v` with the decimals its size calls for, in the interface's language.
fn num(v: f64) -> String {
    number_text(v, decimals(v), false, lang())
}

fn with_unit((v, unit): (f64, &str)) -> String {
    format!("{} {unit}", num(v))
}

#[component]
pub fn PetActivityPanel(
    /// The PET whose segmentations are measured.
    store: Signal<Option<SeriesStore>>,
    /// What the reader set for the dose estimate.
    settings: RwSignal<DosimetrySettings>,
) -> impl IntoView {
    let layers = Memo::new(move |_| -> Vec<(String, LayerActivity)> {
        let Some(store) = store.get() else {
            return Vec::new();
        };
        let Some(Ok(stack)) = store.stack() else {
            return Vec::new();
        };
        // Frames coming in.
        store.version();
        let Some(grid) = native_grid(&stack, 0..stack.len()).ok() else {
            return Vec::new();
        };
        let voxel_ml = grid.spacing.iter().product::<f64>() / 1000.0;
        let info = PetInfo::from_instances(&stack.instances);
        let (_, suv) = PetScale::of(&info);
        let settings = settings.get();
        store
            .segmentations()
            .into_iter()
            .filter(|seg| {
                seg.version();
                seg.has_content()
            })
            .map(|seg| {
                let segments = seg.segments().get();
                let activities = seg.with_labelmap(|map| {
                    let frames: Vec<Option<Arc<DecodedFrame>>> = (0..map.slices)
                        .map(|k| {
                            (map.is_allocated(k) && map.slice_labelled(k) > 0)
                                .then(|| store.frame(k))
                                .flatten()
                        })
                        .collect();
                    segment_activities(
                        map,
                        |k| {
                            frames
                                .get(k)
                                .and_then(Option::as_ref)
                                .map(|f| f.values.as_slice())
                        },
                        voxel_ml,
                    )
                });
                let shown = match activities {
                    Ok(activities) => {
                        let names: Vec<(u8, String, String)> = segments
                            .iter()
                            .map(|s| (s.number, s.label.clone(), hex(s.color)))
                            .collect();
                        LayerActivity::Ready(Box::new(report(
                            &info,
                            suv.clone(),
                            &activities,
                            &names,
                            &settings,
                        )))
                    }
                    Err(_) => LayerActivity::Pending,
                };
                (seg.name().get(), shown)
            })
            .collect()
    });
    // The settings and what they come from: those of the first segmentation measured.
    let first = Memo::new(move |_| {
        layers.with(|l| {
            l.iter().find_map(|(_, a)| match a {
                LayerActivity::Ready(r) => Some((**r).clone()),
                LayerActivity::Pending => None,
            })
        })
    });

    let segment_rows = move |r: &ActivityReport| {
        r.rows
            .iter()
            .map(|row| {
                let suv_line = row.suv_max.zip(row.suv_mean).map(|(max, mean)| {
                    view! {
                        <dt>"SUVmax"</dt>
                        <dd data-testid="pet-activity-suv-max">{num(max)}</dd>
                        <dt>{move || tr("SUVmoy")}</dt>
                        <dd>{num(mean)}</dd>
                    }
                });
                let raw_line = row.suv_max.is_none().then(|| {
                    let unit = r.value_unit.clone();
                    view! {
                        <dt>{move || tr("Max / moy.")}</dt>
                        <dd>{format!("{} / {} {unit}", num(row.max), num(row.mean))}</dd>
                    }
                });
                let tla = row.total_suv_ml.map(|v| {
                    view! {
                        <dt title=move || tr("SUVmoy × volume (TLG pour le FDG)")>{move || tr("Activité lésionnelle totale")}</dt>
                        <dd>{format!("{} SUV·ml", num(v))}</dd>
                    }
                });
                let activity = row.activity_bq.map(|bq| {
                    view! {
                        <dt>{move || tr("Activité")}</dt>
                        <dd data-testid="pet-activity-bq">{with_unit(activity_parts(bq))}</dd>
                    }
                });
                let injected = row.injected_percent.map(|p| {
                    view! {
                        <dt>{move || tr("Part de l'activité injectée")}</dt>
                        <dd>{format!("{} %", number_text(p, 3, false, lang()))}</dd>
                    }
                });
                let dose = row.dose.map(|d| {
                    view! {
                        <dt class="pet-dose-label">{move || tr("Dose absorbée estimée")}</dt>
                        <dd class="pet-dose-value" data-testid="pet-activity-dose">
                            {with_unit(dose_parts(d.absorbed_dose_gy))}
                        </dd>
                    }
                });
                view! {
                    <div
                        class="pet-activity-segment"
                        data-testid="pet-activity-segment"
                        data-label=row.label
                        data-volume-ml=format!("{:.4}", row.volume_ml)
                        data-suv-max=row.suv_max.map(|v| format!("{v:.4}")).unwrap_or_default()
                        data-suv-mean=row.suv_mean.map(|v| format!("{v:.4}")).unwrap_or_default()
                        data-activity-bq=row.activity_bq.map(|v| format!("{v:.1}")).unwrap_or_default()
                        data-dose-gy=row.dose.map(|d| format!("{:.6e}", d.absorbed_dose_gy)).unwrap_or_default()
                    >
                        <div class="pet-activity-name">
                            <span class="legend-swatch" style=format!("background: {}", row.color)></span>
                            <span>{row.name.clone()}</span>
                        </div>
                        <dl class="pet-activity-values">
                            <dt>{move || tr("Volume")}</dt>
                            <dd>{format!("{} ml", num(row.volume_ml))}</dd>
                            {suv_line}
                            {raw_line}
                            {tla}
                            {activity}
                            {injected}
                            {dose}
                        </dl>
                    </div>
                }
            })
            .collect_view()
    };

    let dosimetry = move || {
        let r = first.get()?;
        let nuclide_options = {
            let detected = r.detected.map(|n| n.id);
            let chosen = settings.with(|s| s.nuclide);
            let auto_label = match detected {
                Some(id) => trf("{n} (détecté)", &[("n", id.to_owned())]),
                None => tr("Non reconnu").to_owned(),
            };
            let mut options = vec![
                view! {
                    <option value="" selected=chosen.is_none()>{auto_label}</option>
                }
                .into_any(),
            ];
            options.extend(RADIONUCLIDES.iter().map(|n| {
                view! { <option value=n.id selected=chosen == Some(n.id)>{n.id}</option> }
                    .into_any()
            }));
            options
        };
        let physical = r.nuclide.map(|n| {
            view! {
                <dt>{move || tr("Demi-vie physique")}</dt>
                <dd>{with_unit(half_life_parts(n.half_life_s))}</dd>
            }
        });
        let elapsed = r.elapsed_s.map(|s| {
            view! {
                <dt>{move || tr("Injection → série")}</dt>
                <dd>{with_unit(half_life_parts(s))}</dd>
            }
        });
        let effective = r.effective_half_life_s.map(|s| {
            view! {
                <dt>{move || tr("Demi-vie effective")}</dt>
                <dd data-testid="pet-dosimetry-teff">{with_unit(half_life_parts(s))}</dd>
            }
        });
        let biological_value = r
            .biological_h
            .map(|h| number_text(h, 1, false, lang()).replace(',', "."))
            .unwrap_or_default();
        let default_note = match (r.tracer, r.default_biological_h) {
            (Some(tracer), Some(h)) => trf(
                "Par défaut pour {tracer} : {h} h (rétention lésionnelle typique).",
                &[("tracer", tracer.to_owned()), ("h", num(h))],
            ),
            (Some(tracer), None) => trf(
                "Par défaut pour {tracer} : aucune élimination biologique (piégeage).",
                &[("tracer", tracer.to_owned())],
            ),
            (None, _) => {
                tr("Traceur non reconnu : aucune élimination biologique par défaut.").to_owned()
            }
        };
        let typed = settings.with(|s| s.biological_h.is_some());
        let no_dose = r.no_dose.clone().map(|why| {
            let text = match why {
                NoDose::Units(u) => trf(
                    "Pas d'estimation de dose : images en {u}, il faut des Bq/ml.",
                    &[("u", u)],
                ),
                NoDose::NoElapsedTime => {
                    tr("Pas d'estimation de dose : heure d'injection inconnue.").to_owned()
                }
                NoDose::UnknownNuclide => {
                    tr("Pas d'estimation de dose : radionucléide non reconnu, choisissez-le.")
                        .to_owned()
                }
            };
            view! { <p class="pet-suv-unavailable" data-testid="pet-dosimetry-unavailable">{text}</p> }
        });
        let radiopharmaceutical = (!r.radiopharmaceutical.trim().is_empty()).then(|| {
            let name = r.radiopharmaceutical.clone();
            view! {
                <dt>{move || tr("Radiopharmaceutique")}</dt>
                <dd>{name}</dd>
            }
        });
        Some(view! {
            <div class="pet-dosimetry" data-testid="pet-dosimetry">
                <h4>{move || tr("Estimation de la dose absorbée")}</h4>
                <label class="pet-row">
                    <span>{move || tr("Radionucléide")}</span>
                    <select
                        data-testid="pet-dosimetry-nuclide"
                        on:change=move |ev| {
                            let id = event_target_value(&ev);
                            let chosen = dosimetry::radionuclide(&id).map(|n| n.id);
                            settings.update(|s| s.nuclide = chosen);
                        }
                    >
                        {nuclide_options}
                    </select>
                </label>
                <dl class="pet-suv">
                    {radiopharmaceutical}
                    {physical}
                    {elapsed}
                    {effective}
                </dl>
                <label class="pet-row">
                    <span>{move || tr("Demi-vie biologique (h)")}</span>
                    <input
                        type="number"
                        min="0"
                        step="any"
                        placeholder="∞"
                        data-testid="pet-dosimetry-tbio"
                        prop:value=biological_value
                        on:change=move |ev| {
                            let text = event_target_value(&ev);
                            let typed = text.trim().replace(',', ".");
                            let value = if typed.is_empty() {
                                Some(None)
                            } else {
                                match typed.parse::<f64>() {
                                    Ok(h) if h.is_finite() && h > 0.0 => Some(Some(h)),
                                    _ => return,
                                }
                            };
                            settings.update(|s| s.biological_h = value);
                        }
                    />
                    {typed.then(|| view! {
                        <button
                            type="button"
                            class="pet-preset"
                            data-testid="pet-dosimetry-tbio-reset"
                            title=move || tr("Revenir à la valeur par défaut")
                            on:click=move |_| settings.update(|s| s.biological_h = None)
                        >
                            {move || tr("Défaut")}
                        </button>
                    })}
                </label>
                <p class="hint">{default_note}</p>
                <label class="pet-row">
                    <span>{move || tr("Masse volumique (g/ml)")}</span>
                    <input
                        type="number"
                        min="0.1"
                        step="0.01"
                        data-testid="pet-dosimetry-density"
                        prop:value=move || settings.with(|s| format!("{}", s.density))
                        on:change=move |ev| {
                            if let Ok(d) = event_target_value(&ev).trim().replace(',', ".").parse::<f64>()
                                && d.is_finite()
                                && d > 0.0
                            {
                                settings.update(|s| s.density = d);
                            }
                        }
                    />
                </label>
                {no_dose}
                <p class="hint pet-dosimetry-note">
                    {move || tr("Estimation indicative, pas pour un usage clinique : fixation croissant linéairement de l'injection au début de la série, puis décroissance mono-exponentielle (demi-vie effective), énergie des émissions non pénétrantes déposée sur place (ni photons ni irradiation croisée), masse = volume × masse volumique.")}
                </p>
            </div>
        })
    };

    move || {
        let shown = layers.get();
        (!shown.is_empty()).then(|| {
            let blocks = shown
                .into_iter()
                .map(|(name, activity)| {
                    let body = match &activity {
                        LayerActivity::Ready(r) => segment_rows(r).into_any(),
                        LayerActivity::Pending => view! {
                            <p class="hint" data-testid="pet-activity-pending">
                                {move || tr("Valeurs en attente : images de la TEP en cours de chargement…")}
                            </p>
                        }
                        .into_any(),
                    };
                    view! {
                        <div class="pet-activity-layer">
                            <h4>{name}</h4>
                            {body}
                        </div>
                    }
                })
                .collect_view();
            view! {
                <section class="segmentation-panel pet-activity" data-testid="pet-activity">
                    <h3>{move || tr("Activité dans les segments (TEP)")}</h3>
                    {blocks}
                    {dosimetry}
                </section>
            }
        })
    }
}
