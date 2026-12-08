//! Items of the « Épaisseur » menu of the toolbar (BF-04): the projection mode of the active
//! cell's slab (none, MIP, MinIP, mean) and its thickness (5, 10, 20, 40 mm or typed). On an MPR
//! plane, a mode or a thickness clicked with Shift goes to the cells showing the other planes of
//! its base series too (`mpr_peer_cells`).

use leptos::prelude::*;
use oxideviewer_core::mpr::{Slab, SlabMode};

use crate::components::viewport::ViewState;
use crate::i18n::tr;

/// Thicknesses offered, in mm.
pub const THICKNESSES_MM: [f64; 4] = [5.0, 10.0, 20.0, 40.0];
/// Thickness of a slab whose mode is chosen first, in mm.
pub const DEFAULT_THICKNESS_MM: f64 = 20.0;

/// The slab after choosing `mode` (`None`: a thin image again): the thickness stays, or
/// `last` (the one shown in the menu) when there was no slab.
pub fn with_mode(current: Option<Slab>, mode: Option<SlabMode>, last: f64) -> Option<Slab> {
    let mode = mode?;
    let thickness = current.map_or(last, |s| s.thickness_mm);
    Slab::new(mode, thickness)
}

/// The slab after choosing a thickness: the mode stays, MIP when there was no slab; `None`
/// keeps `current` for a thickness that is not a positive number.
pub fn with_thickness(current: Option<Slab>, thickness_mm: f64) -> Option<Slab> {
    let mode = current.map_or(SlabMode::Mip, |s| s.mode);
    Slab::new(mode, thickness_mm).or(current)
}

/// A thickness typed in the menu, in mm (`12`, `7.5`, `7,5`); `None` if it is not a positive
/// number.
pub fn parse_thickness(text: &str) -> Option<f64> {
    let value: f64 = text.trim().replace(',', ".").parse().ok()?;
    (value.is_finite() && value > 0.0).then_some(value.min(Slab::MAX_THICKNESS_MM))
}

/// `20`, `7.5`: a thickness as the menu writes it.
pub fn thickness_text(thickness_mm: f64) -> String {
    let text = format!("{thickness_mm:.1}");
    text.strip_suffix(".0").unwrap_or(&text).to_owned()
}

/// The cells among the first `cells` of `assignments` showing another MPR plane
/// (`mpr:<plane>:<base>`) of the base series of the plane cell `active` shows; empty when it
/// shows none.
pub fn mpr_peer_cells(assignments: &[Option<String>], cells: usize, active: usize) -> Vec<usize> {
    let base_of = |uid: &str| {
        uid.strip_prefix("mpr:")
            .and_then(|rest| rest.split_once(':'))
            .map(|(plane, base)| (plane.to_owned(), base.to_owned()))
    };
    let Some((plane, base)) = assignments
        .get(active)
        .and_then(|a| a.as_deref())
        .and_then(base_of)
    else {
        return Vec::new();
    };
    let mut planes = vec![plane];
    (0..cells.min(assignments.len()))
        .filter(|&cell| cell != active)
        .filter(|&cell| {
            assignments[cell]
                .as_deref()
                .and_then(base_of)
                .is_some_and(|(p, b)| {
                    // One cell per other plane.
                    let new = b == base && !planes.contains(&p);
                    if new {
                        planes.push(p);
                    }
                    new
                })
        })
        .collect()
}

/// Mode buttons, thickness buttons and field of the menu, acting on `target` (the state of
/// the active cell) and, clicked with Shift, on `peers` too (the cells of the other MPR planes
/// of its base: `mpr_peer_cells`).
#[component]
pub fn SlabMenuItems(
    target: Signal<RwSignal<ViewState>>,
    peers: Signal<Vec<RwSignal<ViewState>>>,
) -> impl IntoView {
    let slab = Signal::derive(move || target.get().with(|s| s.slab));
    // Thickness shown while there is no slab, the one a mode starts with.
    let last = RwSignal::new(DEFAULT_THICKNESS_MM);
    Effect::new(move |_| {
        if let Some(s) = slab.get()
            && last.get_untracked() != s.thickness_mm
        {
            last.set(s.thickness_mm);
        }
    });
    let set_on = |state: RwSignal<ViewState>, next: Option<Slab>| {
        if state.with_untracked(|s| s.slab) != next {
            state.update(|s| s.slab = next);
        }
    };
    let set = move |next: Option<Slab>| set_on(target.get_untracked(), next);
    // Shift + click: the active cell's new slab on the other planes too.
    let set_all = move |next: Option<Slab>, shift: bool| {
        set(next);
        if shift {
            for state in peers.get_untracked() {
                set_on(state, next);
            }
        }
    };
    let modes: [(&'static str, Option<SlabMode>, &'static str, &'static str); 4] = [
        (
            "slab-mode-none",
            None,
            "Aucune",
            "Coupe fine, sans épaisseur",
        ),
        (
            "slab-mode-mip",
            Some(SlabMode::Mip),
            "MIP",
            "Projection d'intensité maximale",
        ),
        (
            "slab-mode-minip",
            Some(SlabMode::MinIp),
            "MinIP",
            "Projection d'intensité minimale",
        ),
        (
            "slab-mode-mean",
            Some(SlabMode::Mean),
            "Moyenne",
            "Moyenne des valeurs dans l'épaisseur",
        ),
    ];
    view! {
        <div class="slab-modes" role="group" aria-label=move || tr("Mode de projection")>
            {modes
                .into_iter()
                .map(|(testid, mode, label, title)| {
                    let on = move || slab.with(|s| s.map(|s| s.mode)) == mode;
                    view! {
                        <button
                            type="button"
                            class="tool menu-item"
                            data-testid=testid
                            class:active=on
                            aria-pressed=move || on().to_string()
                            title=move || tr(title)
                            on:click=move |ev| set_all(with_mode(slab.get_untracked(), mode, last.get_untracked()), ev.shift_key())
                        >
                            <span>{move || tr(label)}</span>
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <hr />
        <div class="slab-thicknesses" role="group" aria-label=move || tr("Épaisseur")>
            {THICKNESSES_MM
                .into_iter()
                .map(|t| {
                    let on = move || slab.with(|s| s.is_some_and(|s| s.thickness_mm == t));
                    view! {
                        <button
                            type="button"
                            class="tool slab-thickness"
                            data-testid=format!("slab-thickness-{}", thickness_text(t))
                            class:active=on
                            aria-pressed=move || on().to_string()
                            on:click=move |ev| set_all(with_thickness(slab.get_untracked(), t), ev.shift_key())
                        >
                            {format!("{} mm", thickness_text(t))}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        {move || {
            (!peers.with(Vec::is_empty))
                .then(|| {
                    view! {
                        <p class="slab-peers-hint" data-testid="slab-peers-hint">
                            {move || tr("Maj + clic : les trois plans MPR")}
                        </p>
                    }
                })
        }}
        <label class="fps slab-input">
            {move || tr("Épaisseur")}
            <input
                type="number"
                data-testid="slab-thickness-input"
                min="0.5"
                max="100"
                step="0.5"
                prop:value=move || thickness_text(last.get())
                on:change=move |ev| {
                    if let Some(t) = parse_thickness(&event_target_value(&ev)) {
                        last.set(t);
                        set(with_thickness(slab.get_untracked(), t));
                    }
                }
            />
            " mm"
        </label>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_and_thicknesses_combine() {
        let mip20 = Slab::new(SlabMode::Mip, 20.0);
        // A mode first: the thickness shown.
        assert_eq!(with_mode(None, Some(SlabMode::Mip), 20.0), mip20);
        // Another mode keeps the thickness; « Aucune » drops the slab.
        assert_eq!(
            with_mode(mip20, Some(SlabMode::Mean), 5.0),
            Slab::new(SlabMode::Mean, 20.0)
        );
        assert_eq!(with_mode(mip20, None, 20.0), None);
        // A thickness first: MIP; then the mode stays.
        assert_eq!(with_thickness(None, 20.0), mip20);
        let minip = Slab::new(SlabMode::MinIp, 5.0);
        assert_eq!(
            with_thickness(minip, 40.0),
            Slab::new(SlabMode::MinIp, 40.0)
        );
        // Not a thickness: unchanged.
        assert_eq!(with_thickness(minip, f64::NAN), minip);
        assert_eq!(with_thickness(None, 0.0), None);
    }

    #[test]
    fn peers_are_the_other_planes_of_the_base() {
        let uid = |s: &str| Some(s.to_owned());
        let cells = [
            uid("mpr:Axial:1.2"),
            uid("mpr:Coronal:1.2"),
            uid("mpr:Sagittal:1.2"),
            uid("vrt:1.2"),
            uid("mpr:Coronal:1.3"),
            uid("mpr:Coronal:1.2"),
            None,
        ];
        assert_eq!(mpr_peer_cells(&cells, 7, 0), vec![1, 2]);
        assert_eq!(mpr_peer_cells(&cells, 7, 1), vec![0, 2]);
        // Only the visible cells; none for a cell that shows no MPR plane.
        assert_eq!(mpr_peer_cells(&cells, 2, 2), vec![0, 1]);
        assert_eq!(mpr_peer_cells(&cells, 7, 3), Vec::<usize>::new());
        assert_eq!(mpr_peer_cells(&cells, 7, 4), Vec::<usize>::new());
        assert_eq!(mpr_peer_cells(&cells, 7, 6), Vec::<usize>::new());
        assert_eq!(mpr_peer_cells(&cells, 7, 9), Vec::<usize>::new());
    }

    #[test]
    fn typed_thicknesses() {
        assert_eq!(parse_thickness(" 12 "), Some(12.0));
        assert_eq!(parse_thickness("7,5"), Some(7.5));
        assert_eq!(parse_thickness("250"), Some(100.0));
        assert_eq!(parse_thickness("0"), None);
        assert_eq!(parse_thickness("-3"), None);
        assert_eq!(parse_thickness("abc"), None);
        assert_eq!(parse_thickness("inf"), None);
        assert_eq!(thickness_text(20.0), "20");
        assert_eq!(thickness_text(7.5), "7.5");
    }
}
