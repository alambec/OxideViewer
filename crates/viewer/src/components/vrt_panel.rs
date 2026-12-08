//! The « 3D » tab of the right panel: preset, shift and opacity of the
//! transfer function, shading, sampling quality and crop box of the visible
//! 3D cell, written to its `VrtState` (the presets of its modality, an MR's
//! shift in % of its reference intensity); and the « Surfaces » group (spec
//! « vrt-rt-seg-dose » §9): the switch and the opacity of the cell's
//! surfaces (`VrtState::surfaces_visible`, `surface_opacity`), and the
//! objects of its CT, each with its colour, name, source, notes and the eye
//! of its tab (`Segment::visible`, `StructureSet::hidden`, through
//! `on_surface_eye`). Every control follows a memo of its part of the state:
//! dragging a slider rebuilds nothing.

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::vrt::{CropBox, Modality3d, Mode};

use crate::components::icons::{ToolIcon, eye_icon, tool_icon};
use crate::i18n::{tr, trf};
use crate::keymap::{KeyAction, hinted};
use crate::vrt::{
    MAX_OPACITY_SCALE, Quality, VrtState, VrtVolume, crop_axis_labels, crop_note, max_shift,
    menu_presets, mode_key, preset_label, shift_text,
};
use crate::vrt_surfaces::{SurfaceKey, SurfaceSceneState};

/// What a row of the « Surfaces » group shows that does not change with an
/// eye: its rows are rebuilt only when objects come or go.
#[derive(Debug, Clone, PartialEq)]
struct SurfaceRow {
    key: SurfaceKey,
    name: String,
    source: String,
    rgb: [u8; 3],
    external: bool,
    oblique_planes: usize,
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// « n plans obliques non montrés » of a structure, `None` without one.
fn oblique_text(n: usize) -> Option<String> {
    match n {
        0 => None,
        1 => Some(tr("1 plan oblique non montré").to_owned()),
        n => Some(trf(
            "{n} plans obliques non montrés",
            &[("n", n.to_string())],
        )),
    }
}

/// What the crop sliders need of the volume.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CropGeometry {
    /// `CropBox::full`: millimetres from the first edge along each axis.
    full: CropBox,
    labels: [(&'static str, &'static str); 3],
}

/// Name of a rendering mode.
fn mode_label(key: &str) -> &'static str {
    match key {
        "mip" => "MIP",
        "minip" => "MinIP",
        "drr" => "DRR",
        _ => tr("Composite"),
    }
}

/// Millimetres of a slider, one decimal at most.
fn mm_text(value: f64) -> String {
    let text = format!("{value:.1}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Edits the state of the cell, if it has one.
fn edit(state: RwSignal<Option<VrtState>>, f: impl FnOnce(&mut VrtState)) {
    state.update(|s| {
        if let Some(s) = s {
            f(s);
        }
    });
}

#[component]
pub fn VrtPanel(
    /// State of the visible 3D cell.
    state: RwSignal<Option<VrtState>>,
    /// Its volume, once built.
    volume: Signal<Option<Arc<VrtVolume>>>,
    /// Whether a PET is fused in that cell (the crop cuts it too).
    pet_fused: Signal<bool>,
    /// Whether a dose is overlaid in that cell (the crop cuts it too).
    #[prop(optional, into)]
    dose_fused: Signal<bool>,
    /// The surfaces of its CT (`SurfaceStore::state`): the candidates of the
    /// tabs and what the cell leaves out.
    surfaces: Signal<Option<SurfaceSceneState>>,
    /// The eye of a row: the object's, in its tab (a segment's `visible`, a
    /// structure's `hidden`).
    on_surface_eye: Callback<SurfaceKey>,
) -> impl IntoView {
    // Memos of the parts each control shows: a slider must not be rebuilt
    // (and dropped from under the pointer) while it is dragged.
    let preset = Memo::new(move |_| {
        state.with(|s| s.as_ref().map_or(crate::vrt::DEFAULT_PRESET, |s| s.preset))
    });
    let modality =
        Memo::new(move |_| state.with(|s| s.as_ref().map_or(Modality3d::Ct, |s| s.modality)));
    let shift = Memo::new(move |_| state.with(|s| s.as_ref().map_or(0.0, |s| s.shift)));
    let opacity = Memo::new(move |_| state.with(|s| s.as_ref().map_or(1.0, |s| s.opacity_scale)));
    let shading = Memo::new(move |_| state.with(|s| s.as_ref().is_some_and(|s| s.shading)));
    let quality = Memo::new(move |_| state.with(|s| s.as_ref().map(|s| s.quality)));
    let crop = Memo::new(move |_| state.with(|s| s.as_ref().and_then(|s| s.crop)));
    let geometry = Memo::new(move |_| {
        volume.with(|v| {
            v.as_ref().map(|v| CropGeometry {
                full: CropBox::full(&v.volume),
                labels: crop_axis_labels(&v.volume),
            })
        })
    });
    let mode = move || {
        oxideviewer_core::vrt::preset(preset.get())
            .map(|p| mode_label(mode_key(p.mode)))
            .unwrap_or("")
    };
    // The DRR: its shift is an attenuation threshold, its window in mm of
    // water (spec « vrt-rtplan » §8).
    let drr = Memo::new(move |_| {
        oxideviewer_core::vrt::preset(preset.get()).is_some_and(|p| p.mode == Mode::Drr)
    });
    let reference = Memo::new(move |_| volume.with(|v| v.as_ref().and_then(|v| v.reference)));
    let window = Memo::new(move |_| {
        let reference = reference.get();
        state.with(|s| s.as_ref().and_then(|s| s.shown_window(reference)))
    });
    let window_text = move || {
        window.get().map(|w| {
            let half = w.width / 2.0;
            format!("{:.0} – {:.0} mm", w.center - half, w.center + half)
        })
    };
    // The « Surfaces » group: the rows (rebuilt only when objects come or
    // go), their eyes and what the cell leaves out (each a memo of its own).
    let surface_rows = Memo::new(move |_| {
        surfaces.with(|s| {
            s.as_ref().map_or_else(Vec::new, |s| {
                s.candidates
                    .iter()
                    .map(|c| SurfaceRow {
                        key: c.key.clone(),
                        name: c.name.clone(),
                        source: c.source.clone(),
                        rgb: c.rgb,
                        external: c.external,
                        oblique_planes: c.oblique_planes,
                    })
                    .collect::<Vec<_>>()
            })
        })
    });
    let has_surfaces = Memo::new(move |_| surface_rows.with(|rows| !rows.is_empty()));
    let open_eyes = Memo::new(move |_| {
        surfaces.with(|s| {
            s.as_ref().map_or_else(Vec::new, |s| {
                s.candidates
                    .iter()
                    .filter(|c| c.visible)
                    .map(|c| c.key.clone())
                    .collect::<Vec<_>>()
            })
        })
    });
    let left_out = Memo::new(move |_| {
        surfaces.with(|s| s.as_ref().map_or_else(Vec::new, |s| s.left_out.clone()))
    });
    let surfaces_shown =
        Memo::new(move |_| state.with(|s| s.as_ref().is_none_or(|s| s.surfaces_visible)));
    let surface_opacity = Memo::new(move |_| {
        state.with(|s| {
            s.as_ref()
                .map_or(oxideviewer_core::vrt::DEFAULT_SURFACE_OPACITY, |s| {
                    s.surface_opacity
                })
        })
    });
    let surface_row = move |row: SurfaceRow| {
        let SurfaceRow {
            key,
            name,
            source,
            rgb,
            external,
            oblique_planes,
        } = row;
        let shown = {
            let key = key.clone();
            Signal::derive(move || open_eyes.with(|keys| keys.contains(&key)))
        };
        let dropped = {
            let key = key.clone();
            Signal::derive(move || left_out.with(|keys| keys.contains(&key)))
        };
        let segment = matches!(key, SurfaceKey::Segment { .. });
        let row_name = name.clone();
        let eye_label = move || {
            tr(match (segment, shown.get()) {
                (true, true) => "Masquer le segment",
                (true, false) => "Afficher le segment",
                (false, true) => "Masquer la structure",
                (false, false) => "Afficher la structure",
            })
        };
        view! {
            <li
                class="legend-segment vrt-surface-row"
                class:hidden-segment=move || !shown.get()
                class:not-in-3d=move || dropped.get()
                data-testid="vrt-surface-row"
                data-name=row_name
            >
                <span class="legend-swatch" style=format!("background: {}", hex(rgb))></span>
                <span class="vrt-surface-text">
                    <span class="legend-label" data-testid="vrt-surface-name">{name}</span>
                    <span class="vrt-surface-source">{source}</span>
                    {external.then(|| view! {
                        <span class="vrt-surface-note" data-testid="vrt-surface-external">
                            {move || tr("EXTERNAL : quart de l'opacité")}
                        </span>
                    })}
                    {move || dropped.get().then(|| view! {
                        <span class="vrt-surface-note warning" data-testid="vrt-surface-dropped">
                            {move || tr("non montrée (16 au plus)")}
                        </span>
                    })}
                    {(oblique_planes > 0).then(|| view! {
                        <span class="vrt-surface-note warning" data-testid="vrt-surface-oblique">
                            {move || oblique_text(oblique_planes)}
                        </span>
                    })}
                </span>
                <button
                    class="icon"
                    data-testid="vrt-surface-visible"
                    aria-pressed=move || shown.get().to_string()
                    title=eye_label
                    aria-label=eye_label
                    on:click=move |_| on_surface_eye.run(key.clone())
                >
                    {eye_icon(shown)}
                </button>
            </li>
        }
    };
    let switch_label = move || {
        hinted(
            if surfaces_shown.get() {
                "Masquer les surfaces"
            } else {
                "Afficher les surfaces"
            },
            KeyAction::Overlays,
        )
    };
    let all_presets = Memo::new(move |_| menu_presets(modality.get()));
    let preset_buttons = move || {
        all_presets.with(|list| {
            list.iter()
                .map(|p| {
                    let id = p.id;
                    view! {
                        <button
                            type="button"
                            class="pet-preset"
                            class:active=move || preset.get() == id
                            aria-pressed=move || (preset.get() == id).to_string()
                            data-testid=format!("vrt-tab-preset-{id}")
                            on:click=move |_| edit(state, |s| s.select_preset(id))
                        >
                            {move || preset_label(id)}
                        </button>
                    }
                })
                .collect_view()
        })
    };
    // The preset new 3Ds of this modality open with (BF-28): the star keeps the one shown;
    // choosing a preset alone keeps nothing, presets are compared by trying them.
    let preferences = use_context::<crate::preferences::UserPreferences>();
    let opening =
        Memo::new(move |_| preferences.map(|p| p.resolved.with(|r| r.vrt_preset(modality.get()))));
    let is_opening = move || opening.get() == Some(preset.get());
    let star_label = move || {
        tr(match (modality.get(), is_opening()) {
            (Modality3d::Ct, true) => "Préréglage d'ouverture des CT",
            (Modality3d::Ct, false) => "Ouvrir les CT avec ce préréglage",
            (Modality3d::Mr, true) => "Préréglage d'ouverture des IRM",
            (Modality3d::Mr, false) => "Ouvrir les IRM avec ce préréglage",
        })
    };
    let default_star = move || {
        preferences.map(|p| {
            view! {
                <button
                    type="button"
                    class="pet-preset vrt-preset-default"
                    class:active=is_opening
                    data-testid="vrt-preset-default"
                    aria-pressed=move || is_opening().to_string()
                    title=star_label
                    on:click=move |_| {
                        let (shown, m) = (preset.get_untracked(), modality.get_untracked());
                        let unset = opening.get_untracked() == Some(shown);
                        p.update(|prefs| {
                            let slot = match m {
                                Modality3d::Ct => &mut prefs.vrt.ct,
                                Modality3d::Mr => &mut prefs.vrt.mr,
                            };
                            *slot = (!unset).then(|| shown.to_owned());
                        });
                    }
                >
                    {move || if is_opening() { tool_icon(ToolIcon::StarFilled).into_any() } else { tool_icon(ToolIcon::Star).into_any() }}
                    <span>{star_label}</span>
                </button>
            }
        })
    };
    let quality_button = move |q: Quality, testid: &'static str, label: &'static str| {
        view! {
            <button
                type="button"
                class="pet-preset"
                class:active=move || quality.get() == Some(q)
                aria-pressed=move || (quality.get() == Some(q)).to_string()
                data-testid=testid
                on:click=move |_| edit(state, |s| s.quality = q)
            >
                {move || tr(label)}
            </button>
        }
    };
    // Sets one bound of the crop box of `axis`, keeping min < max and
    // going back to no crop when the box is the whole volume.
    let set_bound = move |axis: usize, is_max: bool, value: f64| {
        let Some(geo) = geometry.get_untracked() else {
            return;
        };
        edit(state, |s| {
            let mut next = s.crop.unwrap_or(geo.full);
            let (lo, hi) = (geo.full.min[axis], geo.full.max[axis]);
            // A box at least 1 % of the axis wide.
            let gap = (hi - lo) * 0.01;
            if is_max {
                next.max[axis] = value.clamp(next.min[axis] + gap, hi);
            } else {
                next.min[axis] = value.clamp(lo, next.max[axis] - gap);
            }
            s.crop = (next != geo.full).then_some(next);
        });
    };
    let crop_row = move |axis: usize| {
        let bound = move |is_max: bool| {
            move || {
                geometry
                    .get()
                    .map(|geo| match (crop.get(), is_max) {
                        (Some(c), true) => c.max[axis],
                        (Some(c), false) => c.min[axis],
                        (None, true) => geo.full.max[axis],
                        (None, false) => geo.full.min[axis],
                    })
                    .unwrap_or(0.0)
            }
        };
        let (min, max) = (bound(false), bound(true));
        let slider = move |is_max: bool, testid: String, label: &'static str| {
            let value = bound(is_max);
            view! {
                <input
                    type="range"
                    step="any"
                    min=move || geometry.get().map_or(0.0, |g| g.full.min[axis]).to_string()
                    max=move || geometry.get().map_or(1.0, |g| g.full.max[axis]).to_string()
                    data-testid=testid
                    aria-label=move || tr(label)
                    prop:value=move || value().to_string()
                    on:input=move |ev| {
                        if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                            set_bound(axis, is_max, v);
                        }
                    }
                />
            }
        };
        view! {
            <div class="vrt-crop-axis">
                <span class="vrt-crop-label" data-testid=format!("vrt-crop-label-{axis}")>
                    {move || geometry.get().map(|g| format!("{} → {}", g.labels[axis].0, g.labels[axis].1))}
                </span>
                {slider(false, format!("vrt-crop-min-{axis}"), "Minimum")}
                {slider(true, format!("vrt-crop-max-{axis}"), "Maximum")}
                <span class="vrt-crop-range">
                    {move || format!("{} – {} mm", mm_text(min()), mm_text(max()))}
                </span>
            </div>
        }
    };
    view! {
        <section class="segmentation-panel pet-panel vrt-panel" data-testid="vrt-panel" aria-label=move || tr("3D")>
            <h2>{move || tr("3D")}</h2>
            <div class="pet-menu pet-menu-panel">
                <div class="pet-settings">
                    <div class="pet-row">
                        <span>{move || tr("Mode")}</span>
                        <span data-testid="vrt-mode">{mode}</span>
                    </div>
                    <div class="pet-presets pet-row" role="group" aria-label=move || tr("Préréglage de rendu")>
                        {preset_buttons}
                    </div>
                    {default_star}
                    // The DRR's long label above its slider: the slider keeps
                    // its width and its value stays in the tab.
                    <label class="pet-row" class:vrt-row-stacked=move || drr.get()>
                        <span data-testid="vrt-shift-label">
                            {move || if drr.get() { tr("Décalage : seuil d'atténuation (HU)") } else { tr("Décalage") }}
                        </span>
                        // HU of a CT; a fraction of H of an MR (« +12 % »).
                        <input
                            type="range"
                            min=move || (-max_shift(modality.get())).to_string()
                            max=move || max_shift(modality.get()).to_string()
                            step=move || if modality.get() == Modality3d::Mr { "0.01" } else { "1" }
                            data-testid="vrt-shift"
                            prop:value=move || shift.get().to_string()
                            on:input=move |ev| {
                                if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                    edit(state, |s| {
                                        let bound = max_shift(s.modality);
                                        s.shift = v.clamp(-bound, bound);
                                    });
                                }
                            }
                        />
                        <span class="vrt-value">{move || shift_text(shift.get(), modality.get())}</span>
                    </label>
                    {move || drr.get().then(|| view! {
                        <div class="pet-row">
                            <span>{move || tr("Fenêtre en mm d'eau")}</span>
                            <span class="vrt-value" data-testid="vrt-window">{window_text}</span>
                        </div>
                    })}
                    <label class="pet-row">
                        <span>{move || tr("Opacité")}</span>
                        <input
                            type="range"
                            min="0"
                            max=(MAX_OPACITY_SCALE * 100.0).to_string()
                            step="1"
                            data-testid="vrt-opacity"
                            prop:value=move || (opacity.get() * 100.0).round().to_string()
                            on:input=move |ev| {
                                if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                    edit(state, |s| s.opacity_scale = (v / 100.0).clamp(0.0, MAX_OPACITY_SCALE));
                                }
                            }
                        />
                        <span class="vrt-value">{move || format!("{:.0} %", opacity.get() * 100.0)}</span>
                    </label>
                    <label class="pet-row">
                        <input
                            type="checkbox"
                            data-testid="vrt-shading"
                            prop:checked=move || shading.get()
                            on:change=move |ev| {
                                let on = event_target_checked(&ev);
                                edit(state, |s| s.shading = on);
                            }
                        />
                        <span>{move || tr("Ombrage")}</span>
                    </label>
                    <div class="pet-row">
                        <span>{move || tr("Qualité")}</span>
                        <div class="pet-presets pet-row" role="group" aria-label=move || tr("Qualité")>
                            {quality_button(Quality::Fast, "vrt-quality-fast", "Rapide")}
                            {quality_button(Quality::Normal, "vrt-quality-normal", "Normale")}
                            {quality_button(Quality::Fine, "vrt-quality-fine", "Fine")}
                        </div>
                    </div>
                </div>
                <div class="pet-settings vrt-surfaces" data-testid="vrt-surfaces">
                    <h3>{move || tr("Surfaces")}</h3>
                    <Show
                        when=move || has_surfaces.get()
                        fallback=move || view! {
                            <p class="rt-empty" data-testid="vrt-surfaces-empty">
                                {move || if modality.get() == Modality3d::Mr {
                                    tr("Aucune surface : chargez un RTSTRUCT ou une SEG de cette IRM.")
                                } else {
                                    tr("Aucune surface : chargez un RTSTRUCT ou une SEG de cette CT.")
                                }}
                            </p>
                        }
                    >
                        <div class="pet-row">
                            <button
                                type="button"
                                class="pet-switch vrt-surfaces-switch"
                                class:active=move || surfaces_shown.get()
                                data-testid="vrt-surfaces-visible"
                                aria-pressed=move || surfaces_shown.get().to_string()
                                title=switch_label
                                on:click=move |_| edit(state, |s| s.surfaces_visible = !s.surfaces_visible)
                            >
                                {eye_icon(surfaces_shown.into())}
                                <span>{move || tr("Afficher les surfaces")}</span>
                            </button>
                        </div>
                        <label class="pet-row">
                            <span>{move || tr("Opacité des surfaces")}</span>
                            <input
                                type="range"
                                min="0"
                                max="100"
                                step="1"
                                data-testid="vrt-surface-opacity"
                                prop:value=move || (surface_opacity.get() * 100.0).round().to_string()
                                on:input=move |ev| {
                                    if let Ok(v) = event_target_value(&ev).parse::<f32>() {
                                        edit(state, |s| s.surface_opacity = (v / 100.0).clamp(0.0, 1.0));
                                    }
                                }
                            />
                            <span class="vrt-value">{move || format!("{:.0} %", surface_opacity.get() * 100.0)}</span>
                        </label>
                        <ul class="segments vrt-surface-list">
                            {move || surface_rows.get().into_iter().map(surface_row).collect_view()}
                        </ul>
                        <p class="rt-empty" data-testid="vrt-surfaces-hint">
                            {move || if modality.get() == Modality3d::Mr {
                                tr("Double-clic : surface d'entrée d'une structure ou d'un segment, sinon l'IRM.")
                            } else {
                                tr("Double-clic : surface d'entrée d'une structure ou d'un segment, sinon la CT.")
                            }}
                        </p>
                    </Show>
                </div>
                <div class="pet-settings vrt-crop" data-testid="vrt-crop">
                    <h3>{move || tr("Rognage")}</h3>
                    {move || crop_note(pet_fused.get(), dose_fused.get(), has_surfaces.get()).map(|text| view! {
                        <p class="rt-empty" data-testid="vrt-crop-note">{text}</p>
                    })}
                    {move || if geometry.get().is_some() {
                        view! { <div>{crop_row(0)}{crop_row(1)}{crop_row(2)}</div> }.into_any()
                    } else {
                        view! { <p class="rt-empty">{move || tr("Chargement du volume…")}</p> }.into_any()
                    }}
                </div>
                <div class="pet-settings">
                    <div class="pet-row">
                        <button type="button" class="pet-switch" data-testid="vrt-reset-view" on:click=move |_| edit(state, VrtState::reset_view)>
                            {move || tr("Réinitialiser la vue")}
                        </button>
                        <button type="button" class="pet-switch" data-testid="vrt-reset-settings" on:click=move |_| edit(state, VrtState::reset_settings)>
                            {move || tr("Réinitialiser les réglages")}
                        </button>
                    </div>
                </div>
            </div>
        </section>
    }
}
