//! Window presets of a CT (« Fenêtres CT » menu of the toolbar, keys `1` to `5` by default,
//! `crate::keymap`): OHIF's
//! default CT presets (its `WindowLevelPresets`), in Hounsfield units. Choosing one sets the
//! active cell's window as a W/L drag does (`ViewState::voi`, `user_voi`), so the W/L
//! synchronisation, `R` and the presentation states treat it as the user's window. Which
//! preset is pressed is read from the shown window (`preset_of`), never stored.

use oxideviewer_core::image::{VoiFunction, VoiWindow};

use crate::components::viewport::ViewState;

/// A window of the menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CtWindowPreset {
    /// `wl-preset-{id}` in the page.
    pub id: &'static str,
    /// French source of its name (`tr`).
    pub label: &'static str,
    pub width: f64,
    pub center: f64,
}

const fn preset(id: &'static str, label: &'static str, width: f64, center: f64) -> CtWindowPreset {
    CtWindowPreset {
        id,
        label,
        width,
        center,
    }
}

/// The presets, in the menu's order.
pub const CT_WINDOW_PRESETS: [CtWindowPreset; 5] = [
    preset("soft", "Tissus mous", 400.0, 40.0),
    preset("lung", "Poumon", 1500.0, -600.0),
    preset("liver", "Foie", 150.0, 90.0),
    preset("bone", "Os", 2500.0, 480.0),
    preset("brain", "Cerveau", 80.0, 40.0),
];

impl CtWindowPreset {
    /// Its window, linear: one the user chose, not one of the file.
    pub fn window(&self) -> VoiWindow {
        VoiWindow {
            center: self.center,
            width: self.width,
            function: VoiFunction::Linear,
        }
    }
}

/// The preset whose centre and width `voi` has, if any.
pub fn preset_of(voi: Option<VoiWindow>) -> Option<&'static CtWindowPreset> {
    let voi = voi?;
    let same = |a: f64, b: f64| (a - b).abs() < 1e-6;
    CT_WINDOW_PRESETS
        .iter()
        .find(|p| same(p.center, voi.center) && same(p.width, voi.width))
}

/// `preset` as the window of `state`, the user's.
pub fn apply(state: &mut ViewState, preset: &CtWindowPreset) {
    state.voi = Some(preset.window());
    state.user_voi = true;
}

/// Why a grey image of modality `modality` (that of its source series) takes no preset:
/// `None` for a CT.
pub fn refusal(modality: Option<&str>) -> Option<&'static str> {
    match modality.map(str::trim) {
        Some("CT") => None,
        _ => Some("pas un scanner"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::mpr::{Slab, SlabMode};

    fn window(center: f64, width: f64) -> VoiWindow {
        VoiWindow {
            center,
            width,
            function: VoiFunction::Linear,
        }
    }

    fn by_id(id: &str) -> &'static CtWindowPreset {
        CT_WINDOW_PRESETS.iter().find(|p| p.id == id).unwrap()
    }

    #[test]
    fn presets_are_ohif_ct_windows() {
        assert_eq!(
            CT_WINDOW_PRESETS.map(|p| (p.id, p.width, p.center)),
            [
                ("soft", 400.0, 40.0),
                ("lung", 1500.0, -600.0),
                ("liver", 150.0, 90.0),
                ("bone", 2500.0, 480.0),
                ("brain", 80.0, 40.0),
            ]
        );
        assert_eq!(CT_WINDOW_PRESETS[1].window(), window(-600.0, 1500.0));
    }

    #[test]
    fn shown_window_names_its_preset() {
        let id = |voi: Option<VoiWindow>| preset_of(voi).map(|p| p.id);
        assert_eq!(id(Some(by_id("lung").window())), Some("lung"));
        // Only the centre and the width count.
        let sigmoid = VoiWindow {
            function: VoiFunction::Sigmoid,
            ..window(40.0, 400.0)
        };
        assert_eq!(id(Some(sigmoid)), Some("soft"));
        assert_eq!(id(Some(window(40.0, 400.000_000_1))), Some("soft"));
        assert_eq!(id(Some(window(40.0, 401.0))), None);
        assert_eq!(id(None), None);
    }

    #[test]
    fn apply_sets_the_users_window() {
        let slab = Slab::new(SlabMode::Mip, 20.0);
        let mut state = ViewState {
            voi: Some(window(40.0, 400.0)),
            invert: true,
            slab,
            ..ViewState::default()
        };
        apply(&mut state, by_id("bone"));
        assert_eq!(state.voi, Some(window(480.0, 2500.0)));
        assert!(state.user_voi);
        assert!(state.invert);
        assert_eq!(state.slab, slab);
    }

    #[test]
    fn every_preset_name_and_refusal_is_translated() {
        use crate::i18n::{Lang, translate};
        let texts = CT_WINDOW_PRESETS.map(|p| p.label);
        for text in texts.into_iter().chain(refusal(None)) {
            assert_ne!(translate(Lang::En, text), text, "{text}");
            assert_ne!(
                translate(Lang::De, text),
                translate(Lang::En, text),
                "{text}"
            );
        }
    }

    #[test]
    fn only_a_ct_takes_presets() {
        assert_eq!(refusal(Some("CT")), None);
        assert_eq!(refusal(Some("CT ")), None);
        for modality in [Some("PT"), Some("RTDOSE"), Some("MR"), Some(""), None] {
            assert_eq!(refusal(modality), Some("pas un scanner"), "{modality:?}");
        }
    }
}
