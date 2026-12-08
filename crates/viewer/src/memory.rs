//! Memory profile (`docs/application-ipad.md` §4.1): every budget of the viewer set together, a
//! workstation's or a tablet's. A tablet's process (Safari, the iPad app's WebView) is killed past
//! a limit of the order of 1 to 3 GiB, graphics memory included; the profile is chosen from the
//! native host or a touch-first screen, or set by `memoryProfile` in `config.json`.

use std::cell::Cell;

/// Which set of budgets the viewer works within.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemoryProfile {
    #[default]
    Workstation,
    Tablet,
}

impl MemoryProfile {
    /// `"workstation"` or `"tablet"`, case ignored; anything else is `None`.
    pub fn parse(text: &str) -> Option<MemoryProfile> {
        match text.trim().to_ascii_lowercase().as_str() {
            "workstation" => Some(MemoryProfile::Workstation),
            "tablet" => Some(MemoryProfile::Tablet),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            MemoryProfile::Workstation => "workstation",
            MemoryProfile::Tablet => "tablet",
        }
    }
}

/// The profile: the configured one, else a tablet under the native host or on a screen whose
/// main pointer is a finger, else a workstation.
pub fn choose(
    configured: Option<MemoryProfile>,
    touch_first: bool,
    native_host: bool,
) -> MemoryProfile {
    match configured {
        Some(profile) => profile,
        None if touch_first || native_host => MemoryProfile::Tablet,
        None => MemoryProfile::Workstation,
    }
}

/// What the viewer may keep, in bytes (voxels for the 3D, a count for the workers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budgets {
    /// Decoded frames (`f32`), every series together.
    pub frame_cache: usize,
    /// Reconstructed MPR planes.
    pub reslice_cache: usize,
    /// Slab images (MIP, MinIP, mean).
    pub slab_cache: usize,
    /// Frame textures of one 2D viewport.
    pub viewport_textures: usize,
    /// An MPR volume (`f32`).
    pub mpr: usize,
    /// A fused volume (PET, dose).
    pub overlay: usize,
    /// Voxels of the 3D volume (its texture: two bytes each).
    pub vrt_voxels: u64,
    /// Decode workers at most.
    pub decode_workers: usize,
}

impl Budgets {
    pub fn of(profile: MemoryProfile) -> Budgets {
        match profile {
            MemoryProfile::Workstation => Budgets {
                frame_cache: 1 << 30,
                reslice_cache: 64 << 20,
                slab_cache: 64 << 20,
                viewport_textures: 96 << 20,
                mpr: 512 << 20,
                overlay: 512 << 20,
                vrt_voxels: oxideviewer_core::vrt::VRT_BUDGET_VOXELS,
                decode_workers: 4,
            },
            // Starting values of the analysis (§4.1), to adjust by measures on the target models.
            MemoryProfile::Tablet => Budgets {
                frame_cache: 384 << 20,
                reslice_cache: 32 << 20,
                slab_cache: 32 << 20,
                viewport_textures: 48 << 20,
                mpr: 256 << 20,
                overlay: 192 << 20,
                vrt_voxels: 32 << 20,
                decode_workers: 2,
            },
        }
    }
}

thread_local! {
    static PROFILE: Cell<MemoryProfile> = const { Cell::new(MemoryProfile::Workstation) };
}

/// Sets the profile, once `config.json` is read (before any study opens).
pub fn set_profile(profile: MemoryProfile) {
    PROFILE.with(|p| p.set(profile));
}

pub fn profile() -> MemoryProfile {
    PROFILE.with(Cell::get)
}

/// The budgets of the current profile.
pub fn budgets() -> Budgets {
    Budgets::of(profile())
}

/// Browser side: the profile from `config.json`, the native host and the screen.
pub mod browser {
    use super::{MemoryProfile, choose, set_profile};
    use leptos::prelude::window;

    /// A screen whose main pointer is a finger (`(pointer: coarse)`): a tablet's.
    fn touch_first() -> bool {
        window()
            .match_media("(pointer: coarse)")
            .ok()
            .flatten()
            .is_some_and(|query| query.matches())
    }

    /// Sets the profile from `memoryProfile` (an unknown value is ignored, with a warning) and
    /// marks `<html data-memory-profile="…">`.
    pub fn apply(configured: Option<&str>) {
        let parsed = configured.and_then(|text| {
            let profile = MemoryProfile::parse(text);
            if profile.is_none() {
                leptos::logging::warn!("oxideviewer: memoryProfile {text:?} ignored");
            }
            profile
        });
        let profile = choose(
            parsed,
            touch_first(),
            crate::host::browser::current().is_some(),
        );
        set_profile(profile);
        if let Some(root) = window().document().and_then(|d| d.document_element()) {
            let _ = root.set_attribute("data-memory-profile", profile.as_str());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_parse() {
        assert_eq!(MemoryProfile::parse("tablet"), Some(MemoryProfile::Tablet));
        assert_eq!(
            MemoryProfile::parse(" Workstation "),
            Some(MemoryProfile::Workstation)
        );
        assert_eq!(MemoryProfile::parse("phone"), None);
        assert_eq!(MemoryProfile::parse(""), None);
        assert_eq!(MemoryProfile::Tablet.as_str(), "tablet");
        assert_eq!(MemoryProfile::Workstation.as_str(), "workstation");
    }

    #[test]
    fn the_configured_profile_wins() {
        let ws = Some(MemoryProfile::Workstation);
        assert_eq!(choose(ws, true, true), MemoryProfile::Workstation);
        assert_eq!(
            choose(Some(MemoryProfile::Tablet), false, false),
            MemoryProfile::Tablet
        );
    }

    #[test]
    fn a_tablet_under_the_host_or_on_a_touch_first_screen() {
        assert_eq!(choose(None, false, true), MemoryProfile::Tablet);
        assert_eq!(choose(None, true, false), MemoryProfile::Tablet);
        assert_eq!(choose(None, false, false), MemoryProfile::Workstation);
    }

    #[test]
    fn a_workstation_keeps_today_s_budgets() {
        let b = Budgets::of(MemoryProfile::Workstation);
        assert_eq!(b.frame_cache, 1 << 30);
        assert_eq!(b.reslice_cache, 64 << 20);
        assert_eq!(b.slab_cache, 64 << 20);
        assert_eq!(b.viewport_textures, 96 << 20);
        assert_eq!(b.mpr, 512 << 20);
        assert_eq!(b.overlay, 512 << 20);
        assert_eq!(b.vrt_voxels, oxideviewer_core::vrt::VRT_BUDGET_VOXELS);
        assert_eq!(b.decode_workers, 4);
    }

    #[test]
    fn a_tablet_keeps_less_of_everything() {
        let (ws, tab) = (
            Budgets::of(MemoryProfile::Workstation),
            Budgets::of(MemoryProfile::Tablet),
        );
        assert_eq!(tab.frame_cache, 384 << 20);
        assert_eq!(tab.viewport_textures, 48 << 20);
        assert_eq!(tab.mpr, 256 << 20);
        assert_eq!(tab.overlay, 192 << 20);
        assert_eq!(tab.vrt_voxels, 32 << 20);
        assert_eq!(tab.decode_workers, 2);
        assert!(tab.reslice_cache < ws.reslice_cache && tab.slab_cache < ws.slab_cache);
        // An MPR volume is built from frames in the cache: both must fit.
        assert!(tab.frame_cache >= tab.mpr);
    }
}
