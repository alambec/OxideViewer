//! The list of every key of the viewer (BF-28): the actions of the key table
//! (`crate::keymap`) with the keys in force, and the fixed keys (`FIXED`: the dialogs', a
//! trace's, the beam's-eye view's, the media cells', the pointer's), in groups filtered by
//! where they act (`ShortcutContext`). Read by the « Raccourcis clavier » popup and the
//! « Raccourcis » tab of the settings; never a list written apart from the table.

use crate::i18n::{Lang, translate};
use crate::keymap::{KeyAction, Keymap, display_in};
use crate::window_presets::CT_WINDOW_PRESETS;

/// Where a shortcut acts, as the shortcuts' list filters them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShortcutContext {
    /// A 2D image cell.
    Image,
    /// A 3D cell.
    Volume,
    /// A 3D cell looking from a beam.
    BeamView,
    /// A video, ECG or audio cell.
    Media,
    /// The mouse and the fingers.
    Pointer,
}

impl ShortcutContext {
    pub const ALL: [ShortcutContext; 5] = [
        ShortcutContext::Image,
        ShortcutContext::Volume,
        ShortcutContext::BeamView,
        ShortcutContext::Media,
        ShortcutContext::Pointer,
    ];

    /// `shortcuts-ctx-{id}` in the page.
    pub fn id(self) -> &'static str {
        match self {
            ShortcutContext::Image => "image",
            ShortcutContext::Volume => "volume",
            ShortcutContext::BeamView => "bev",
            ShortcutContext::Media => "media",
            ShortcutContext::Pointer => "pointer",
        }
    }

    /// French source of its name.
    pub fn label(self) -> &'static str {
        match self {
            ShortcutContext::Image => "Images 2D",
            ShortcutContext::Volume => "3D",
            ShortcutContext::BeamView => "Vue du faisceau",
            ShortcutContext::Media => "Vidéo, ECG et audio",
            ShortcutContext::Pointer => "Souris et tactile",
        }
    }
}

/// A key no one can give to another action.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FixedKey {
    /// `shortcut-row-{id}`.
    pub id: &'static str,
    /// Its group (`ShortcutGroup::id`).
    pub group: &'static str,
    /// Key combinations, each a list of key names (`keymap::display`): `[["Ctrl", "z"]]`.
    pub combos: &'static [&'static [&'static str]],
    /// French sources.
    pub label: &'static str,
    pub note: Option<&'static str>,
}

const fn fixed(
    id: &'static str,
    group: &'static str,
    combos: &'static [&'static [&'static str]],
    label: &'static str,
    note: Option<&'static str>,
) -> FixedKey {
    FixedKey {
        id,
        group,
        combos,
        label,
        note,
    }
}

/// Pointer « keys », shown as keys: the wheel, a drag, clicks, fingers.
pub const POINTER_TOKENS: [&str; 6] = [
    "Wheel",
    "Drag",
    "Click",
    "DoubleClick",
    "TwoFingers",
    "DoubleTap",
];

/// The fixed keys, as the viewer, `trace::trace_key`, `vrt::bev_key`, `video::video_key`
/// and `waveforms::WaveKey::of` take them (`fixed_keys_are_todays`).
pub const FIXED: &[FixedKey] = &[
    fixed(
        "show-shortcuts",
        "everywhere",
        &[&["?"]],
        "Afficher les raccourcis",
        None,
    ),
    fixed(
        "escape",
        "everywhere",
        &[&["Escape"]],
        "Fermer un dialogue, annuler",
        None,
    ),
    fixed(
        "undo",
        "everywhere",
        &[&["Ctrl", "z"]],
        "Annuler",
        Some("segmentation, zones d'une lame"),
    ),
    fixed(
        "redo",
        "everywhere",
        &[&["Ctrl", "y"], &["Ctrl", "Shift", "z"]],
        "Refaire",
        None,
    ),
    fixed(
        "planes-cancel",
        "mpr",
        &[&["Escape"]],
        "Annuler la rotation en cours",
        None,
    ),
    fixed(
        "trace-close",
        "trace",
        &[&["Enter"]],
        "Fermer le tracé",
        None,
    ),
    fixed(
        "trace-vertex",
        "trace",
        &[&["Backspace"]],
        "Retirer le dernier sommet",
        None,
    ),
    fixed(
        "trace-abandon",
        "trace",
        &[&["Escape"]],
        "Abandonner le tracé",
        None,
    ),
    fixed(
        "bev-point",
        "bev",
        &[&["ArrowLeft"], &["ArrowRight"]],
        "Point de contrôle précédent ou suivant",
        Some("couche d'énergie d'un faisceau d'ions"),
    ),
    fixed(
        "bev-beam",
        "bev",
        &[&["ArrowUp"], &["ArrowDown"]],
        "Faisceau précédent ou suivant",
        None,
    ),
    fixed(
        "video-play",
        "video",
        &[&["Space"]],
        "Lecture ou pause",
        None,
    ),
    fixed(
        "video-previous",
        "video",
        &[&["ArrowLeft"], &["ArrowUp"]],
        "Image précédente",
        None,
    ),
    fixed(
        "video-next",
        "video",
        &[&["ArrowRight"], &["ArrowDown"]],
        "Image suivante",
        None,
    ),
    fixed(
        "video-ends",
        "video",
        &[&["Home"], &["End"]],
        "Première ou dernière image",
        None,
    ),
    fixed(
        "video-speed",
        "video",
        &[&["["], &["]"]],
        "Plus lent ou plus rapide",
        None,
    ),
    fixed("video-fit", "video", &[&["r"]], "Ajuster à la case", None),
    fixed(
        "wave-scroll",
        "waveform",
        &[&["ArrowLeft"], &["ArrowRight"]],
        "Défiler d'une seconde",
        None,
    ),
    fixed(
        "wave-page",
        "waveform",
        &[&["Shift", "ArrowLeft"], &["Shift", "ArrowRight"]],
        "Défiler d'une page",
        None,
    ),
    fixed(
        "wave-delete",
        "waveform",
        &[&["Delete"], &["Backspace"]],
        "Supprimer le compas choisi",
        None,
    ),
    fixed(
        "wave-deselect",
        "waveform",
        &[&["Escape"]],
        "Désélectionner",
        None,
    ),
    fixed(
        "wave-play",
        "waveform",
        &[&["Space"]],
        "Lecture ou pause",
        Some("audio"),
    ),
    fixed(
        "pointer-slice",
        "pointer",
        &[&["Wheel"]],
        "Changer de coupe",
        Some("au doigt : deux doigts glissés verticalement"),
    ),
    fixed(
        "pointer-alone",
        "pointer",
        &[&["Shift", "Wheel"]],
        "Faire défiler un seul côté d'un lien",
        Some("examens comparés"),
    ),
    fixed(
        "pointer-pet-window",
        "pointer",
        &[&["Shift", "Drag"]],
        "Fenêtre de la TEP",
        Some("outil Fenêtrage"),
    ),
    fixed(
        "pointer-slab",
        "pointer",
        &[&["Shift", "Click"]],
        "Épaisseur sur les trois plans",
        Some("menu « Épaisseur »"),
    ),
    fixed(
        "pointer-close",
        "pointer",
        &[&["DoubleClick"]],
        "Fermer un polygone ou une polyligne",
        None,
    ),
    fixed(
        "pointer-pick",
        "pointer",
        &[&["DoubleClick"]],
        "Placer la croix sur le point visé",
        Some("3D"),
    ),
    fixed(
        "pointer-zoom",
        "pointer",
        &[&["TwoFingers"]],
        "Zoomer et déplacer",
        Some("pincer"),
    ),
    fixed(
        "pointer-reset",
        "pointer",
        &[&["DoubleTap"]],
        "Réinitialiser la vue",
        Some("2D"),
    ),
    fixed(
        "pointer-pdf",
        "pointer",
        &[&["Ctrl", "Wheel"]],
        "Zoomer un PDF",
        None,
    ),
];

/// A row of the list: an action of the table or a fixed key.
#[derive(Debug, Clone, PartialEq)]
pub struct ShortcutRow {
    /// `shortcut-row-{id}`: the action's id, or the fixed key's.
    pub id: String,
    /// The action, when the row is one of the table's.
    pub action: Option<KeyAction>,
    /// Translated.
    pub label: String,
    pub note: Option<String>,
    /// Key combinations, each a list of key names (`keymap::display` them).
    pub combos: Vec<Vec<String>>,
    pub fixed: bool,
    /// Its keys differ from the site's (the user changed them).
    pub changed: bool,
}

/// A group of rows: « Navigation », « 3D »…
#[derive(Debug, Clone, PartialEq)]
pub struct ShortcutGroup {
    /// `shortcuts-group-{id}`.
    pub id: &'static str,
    /// Translated.
    pub title: String,
    pub note: Option<String>,
    /// Where its keys act; empty: everywhere.
    pub contexts: Vec<ShortcutContext>,
    pub rows: Vec<ShortcutRow>,
}

impl ShortcutGroup {
    /// Whether the list filtered on `context` (`None`: « Tout ») shows it.
    pub fn shown_in(&self, context: Option<ShortcutContext>) -> bool {
        match context {
            None => true,
            Some(c) => self.contexts.is_empty() || self.contexts.contains(&c),
        }
    }
}

/// The groups of the list, from the keys in force (`keymap`) and those below the user's
/// (`site`), in `lang`; the tools without a key left out unless `all_tools`.
pub fn shortcut_groups(
    keymap: &Keymap,
    site: &Keymap,
    lang: Lang,
    all_tools: bool,
) -> Vec<ShortcutGroup> {
    use KeyAction::*;
    use ShortcutContext as C;
    let t = |text: &'static str| translate(lang, text).to_owned();
    let combos_of = |action: KeyAction| -> Vec<Vec<String>> {
        keymap
            .keys(action)
            .iter()
            .map(|k| vec![k.clone()])
            .collect()
    };
    let action_row = |action: KeyAction, note: Option<String>| ShortcutRow {
        id: action.id(),
        action: Some(action),
        label: t(action.label()),
        note,
        combos: combos_of(action),
        fixed: false,
        changed: keymap.keys(action) != site.keys(action),
    };
    let fixed_rows = |group: &str| -> Vec<ShortcutRow> {
        FIXED
            .iter()
            .filter(|f| f.group == group)
            .map(|f| ShortcutRow {
                id: f.id.to_owned(),
                action: None,
                label: t(f.label),
                note: f.note.map(t),
                combos: f
                    .combos
                    .iter()
                    .map(|c| c.iter().map(|k| (*k).to_owned()).collect())
                    .collect(),
                fixed: true,
                changed: false,
            })
            .collect()
    };
    let group = |id: &'static str,
                 title: &'static str,
                 note: Option<&'static str>,
                 contexts: &[ShortcutContext],
                 rows: Vec<ShortcutRow>| ShortcutGroup {
        id,
        title: t(title),
        note: note.map(t),
        contexts: contexts.to_vec(),
        rows,
    };

    let mut navigation: Vec<ShortcutRow> = [NextSlice, PreviousSlice, Cine, Reset, Invert, Open3d]
        .into_iter()
        .map(|a| action_row(a, None))
        .collect();
    navigation.push(action_row(SyncHere, Some(t("examens comparés"))));
    let windows = (1..=5)
        .map(|n| {
            let note = CT_WINDOW_PRESETS
                .get(usize::from(n) - 1)
                .map(|p| format!("W {} · L {}", p.width, p.center));
            action_row(WindowPreset(n), note)
        })
        .collect();
    let mut mpr = vec![
        action_row(PlanesMinus, None),
        action_row(PlanesPlus, Some(t("Maj : 1°"))),
    ];
    mpr.extend(fixed_rows("mpr"));
    let tools: Vec<ShortcutRow> = KeyAction::all()
        .into_iter()
        .filter(|a| matches!(a, Tool(_)))
        .filter(|a| all_tools || !keymap.keys(*a).is_empty())
        .map(|a| action_row(a, None))
        .collect();
    let mut vrt: Vec<ShortcutRow> = [TurnLeft, TurnRight, TurnUp, TurnDown]
        .into_iter()
        .chain((1..=6).map(View))
        .chain([Reset])
        .map(|a| action_row(a, None))
        .collect();
    vrt.push(action_row(Overlays, Some(t("TEP, dose et surfaces"))));
    vrt.push(action_row(DoseStyle, Some(t("isosurfaces ou MIP"))));
    vrt.push(action_row(Open3d, None));
    vrt.push(action_row(BeamView, None));

    // The beam's-eye view: its own keys, and those of the views and of « Vue du faisceau »,
    // which leave it.
    let mut bev = fixed_rows("bev");
    bev.push(ShortcutRow {
        id: "bev-view".into(),
        action: None,
        label: t("Quitter vers une vue standard"),
        note: None,
        combos: (1..=6).flat_map(|n| combos_of(View(n))).collect(),
        fixed: false,
        changed: (1..=6).any(|n| keymap.keys(View(n)) != site.keys(View(n))),
    });
    let mut leave = combos_of(BeamView);
    leave.push(vec!["Escape".into()]);
    bev.push(ShortcutRow {
        id: "bev-leave".into(),
        action: None,
        label: t("Quitter la vue du faisceau"),
        note: None,
        combos: leave,
        fixed: false,
        changed: keymap.keys(BeamView) != site.keys(BeamView),
    });

    let mut groups = vec![
        group("everywhere", "Partout", None, &[], fixed_rows("everywhere")),
        group("navigation", "Navigation", None, &[C::Image], navigation),
        group("ct-windows", "Fenêtres CT", None, &[C::Image], windows),
        group(
            "overlays",
            "Superpositions",
            None,
            &[C::Image],
            vec![
                action_row(Overlays, Some(t("TEP et dose"))),
                action_row(PetAlone, None),
                action_row(DoseStyle, None),
            ],
        ),
        group("mpr", "MPR", Some("outil Croix"), &[C::Image], mpr),
        group(
            "measurements",
            "Mesures et images clés",
            None,
            &[C::Image],
            vec![
                action_row(KeyImage, None),
                action_row(DeleteMeasurement, None),
            ],
        ),
        group("tools", "Outils", None, &[C::Image], tools),
        group(
            "trace",
            "Tracé en cours",
            Some("polygone, polyligne"),
            &[C::Image],
            fixed_rows("trace"),
        ),
        group("vrt", "3D", None, &[C::Volume], vrt),
        group("bev", "Vue du faisceau", None, &[C::BeamView], bev),
        group("video", "Vidéo", None, &[C::Media], fixed_rows("video")),
        group(
            "waveform",
            "ECG et audio",
            None,
            &[C::Media],
            fixed_rows("waveform"),
        ),
        group(
            "pointer",
            "Souris et tactile",
            None,
            &[C::Pointer],
            fixed_rows("pointer"),
        ),
    ];
    groups.retain(|g| !g.rows.is_empty());
    groups
}

/// Whether `row` answers `query` (`lang`: how its keys are written): a single character
/// is a key (`d`); longer, a piece of its label or note, or a key's whole name.
pub fn matches(row: &ShortcutRow, query: &str, lang: Lang) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let key_hit = row
        .combos
        .iter()
        .flatten()
        .any(|k| k.to_lowercase() == q || display_in(k, lang).to_lowercase() == q);
    if q.chars().count() == 1 {
        return key_hit;
    }
    key_hit
        || row.label.to_lowercase().contains(&q)
        || row
            .note
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains(&q))
}

/// French sources of the group titles and notes, for the translation test.
pub const GROUP_TEXTS: [&str; 22] = [
    "Partout",
    "Navigation",
    "Fenêtres CT",
    "Superpositions",
    "MPR",
    "outil Croix",
    "Mesures et images clés",
    "Outils",
    "Tracé en cours",
    "polygone, polyligne",
    "3D",
    "Vue du faisceau",
    "Vidéo",
    "ECG et audio",
    "Souris et tactile",
    "examens comparés",
    "Maj : 1°",
    "TEP, dose et surfaces",
    "isosurfaces ou MIP",
    "TEP et dose",
    "Quitter vers une vue standard",
    "Quitter la vue du faisceau",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::viewport::Tool;
    use KeyAction::*;

    #[test]
    fn fixed_keys_are_todays() {
        use crate::trace::{KeyEffect, trace_key};
        let fixed = |id: &str| FIXED.iter().find(|f| f.id == id).unwrap().combos;
        // A trace's keys: nothing without one, and those three.
        for key in ["Enter", "Backspace", "Escape", "a", "Delete"] {
            assert_eq!(trace_key(None, key), KeyEffect::NotMine);
        }
        assert_eq!(fixed("trace-close"), [["Enter"]]);
        assert_eq!(fixed("trace-vertex"), [["Backspace"]]);
        assert_eq!(fixed("trace-abandon"), [["Escape"]]);
        // The beam's-eye view's own keys.
        for k in ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Escape"] {
            assert!(crate::vrt::bev_key(k, None).is_some(), "{k}");
        }
        assert_eq!(fixed("bev-point"), [["ArrowLeft"], ["ArrowRight"]]);
        assert_eq!(fixed("bev-beam"), [["ArrowUp"], ["ArrowDown"]]);
        // The video cell's keys, every one listed and nothing else.
        let typed = |k: &str| {
            if k == "Space" {
                " ".to_owned()
            } else {
                k.to_owned()
            }
        };
        let video: Vec<&str> = FIXED
            .iter()
            .filter(|f| f.group == "video")
            .flat_map(|f| f.combos.iter().flat_map(|c| c.iter().copied()))
            .collect();
        for key in [
            " ",
            "ArrowLeft",
            "ArrowUp",
            "ArrowRight",
            "ArrowDown",
            "Home",
            "End",
            "[",
            "]",
            "r",
            "R",
        ] {
            assert!(crate::video::video_key(key).is_some(), "{key}");
            let k = crate::keymap::normalize(key).unwrap();
            assert!(video.contains(&k.as_str()), "{key} not listed");
        }
        for key in video {
            assert!(crate::video::video_key(&typed(key)).is_some(), "{key}");
        }
        // The waveform cells' keys.
        use crate::waveforms::WaveKey;
        for (key, shift) in [
            ("ArrowLeft", false),
            ("ArrowRight", true),
            ("Delete", false),
            ("Backspace", false),
            ("Escape", false),
            (" ", false),
        ] {
            assert!(WaveKey::of(key, shift).is_some(), "{key}");
        }
        let wave: Vec<&str> = FIXED
            .iter()
            .filter(|f| f.group == "waveform")
            .flat_map(|f| f.combos.iter().flat_map(|c| c.iter().copied()))
            .filter(|k| *k != "Shift")
            .collect();
        for key in wave {
            assert!(WaveKey::of(&typed(key), false).is_some(), "{key}");
        }
    }

    #[test]
    fn every_action_is_listed() {
        let km = Keymap::default();
        let groups = shortcut_groups(&km, &km, Lang::Fr, true);
        for a in KeyAction::all() {
            let n: usize = groups
                .iter()
                .map(|g| g.rows.iter().filter(|r| r.action == Some(a)).count())
                .sum();
            // The shared actions once per context, but the key image (refused in 3D).
            let expected = if a.contexts().len() == 2 && a != KeyImage {
                2
            } else {
                1
            };
            assert_eq!(n, expected, "{a:?}");
        }
        // Without keys, the tools are left out of the popup.
        let groups = shortcut_groups(&km, &km, Lang::Fr, false);
        assert!(groups.iter().all(|g| g.id != "tools"));
        assert_eq!(groups[0].id, "everywhere");
        assert!(groups[0].shown_in(Some(ShortcutContext::Volume)));
        let vrt = groups.iter().find(|g| g.id == "vrt").unwrap();
        assert!(vrt.shown_in(Some(ShortcutContext::Volume)));
        assert!(!vrt.shown_in(Some(ShortcutContext::Image)));
        assert!(vrt.shown_in(None));
    }

    #[test]
    fn rows_follow_the_keymap() {
        let site = Keymap::default();
        let mut km = site.clone();
        km.assign(Invert, "j", false).unwrap();
        km.assign(KeyAction::Tool(Tool::Length), "m", false)
            .unwrap();
        let groups = shortcut_groups(&km, &site, Lang::Fr, false);
        let rows: Vec<&ShortcutRow> = groups.iter().flat_map(|g| &g.rows).collect();
        let invert = rows.iter().find(|r| r.id == "invert").unwrap();
        assert_eq!(invert.combos, [["j"]]);
        assert!(invert.changed);
        assert!(!rows.iter().any(|r| r.combos.iter().any(|c| c == &["i"])));
        assert!(
            rows.iter()
                .any(|r| r.id == "tool-length" && r.combos == [["m"]])
        );
        // The beam's-eye view's exit follows « Vue du faisceau ».
        km.assign(BeamView, "q", false).unwrap();
        let groups = shortcut_groups(&km, &site, Lang::Fr, false);
        let leave = groups
            .iter()
            .flat_map(|g| &g.rows)
            .find(|r| r.id == "bev-leave")
            .unwrap();
        assert_eq!(leave.combos, [["q"], ["Escape"]]);
    }

    #[test]
    fn question_mark_is_reserved() {
        let mut km = Keymap::default();
        assert!(km.assign(Reset, "?", false).is_err());
    }

    #[test]
    fn search_matches_label_note_and_key() {
        let km = Keymap::default();
        let groups = shortcut_groups(&km, &km, Lang::Fr, false);
        let found = |q: &str| -> Vec<String> {
            groups
                .iter()
                .flat_map(|g| &g.rows)
                .filter(|r| matches(r, q, Lang::Fr))
                .map(|r| r.id.clone())
                .collect()
        };
        assert!(found("dose").contains(&"dose-style".to_owned()));
        assert!(found("poumon").contains(&"wl-preset-2".to_owned()));
        assert!(found("-600").contains(&"wl-preset-2".to_owned()));
        let d = found("d");
        assert!(d.contains(&"dose-style".to_owned()));
        assert!(!d.iter().any(|id| id.starts_with("video")));
        assert!(found("espace").contains(&"cine".to_owned()));
        assert!(found("").len() > 40);
        assert!(found("zzz").is_empty());
    }

    #[test]
    fn texts_are_translated() {
        let mut texts: Vec<&str> = GROUP_TEXTS.to_vec();
        for f in FIXED {
            texts.push(f.label);
            texts.extend(f.note);
        }
        for c in ShortcutContext::ALL {
            texts.push(c.label());
        }
        texts.extend([
            "Molette",
            "Glisser",
            "Clic",
            "Double-clic",
            "Deux doigts",
            "Double tape",
        ]);
        for text in texts {
            assert!(crate::i18n::has_english(text), "{text} not in EN");
        }
    }
}
