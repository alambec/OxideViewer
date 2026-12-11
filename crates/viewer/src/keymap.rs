//! The viewer's keys (BF-28): every action a key triggers in an image or a 3D cell, the
//! keys it has by default (exactly those of before the table) and the user's.
//!
//! A key is `KeyboardEvent.key` normalised (`normalize`): a letter in lower case (Shift is
//! not told apart, `R` = `r`), `" "` → `Space`, names (`ArrowUp`, `Delete`…) as they are;
//! Ctrl, Cmd and Alt are never part of one. An action has 0 to 2 keys and lives in one or
//! both contexts (`KeyContext`); an action shared by both keeps one set of keys. Assigning
//! a key another action of a shared context holds takes it from that action.
//!
//! Some keys are fixed (`reserved`, and the trace, beam's-eye view, video and waveform keys
//! listed by `FIXED`): they belong to dialogs, traces or the media cells' module.

use std::collections::BTreeMap;

use crate::components::viewport::Tool;
use crate::i18n::{Lang, translate};
use crate::preferences::{Rejected, reason};
use crate::window_presets::CT_WINDOW_PRESETS;

/// Where a key acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyContext {
    /// A 2D image cell: a native stack, an MPR plane, a slide.
    Image,
    /// A 3D cell.
    Volume,
}

/// What a key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyAction {
    NextSlice,
    PreviousSlice,
    Reset,
    Invert,
    Overlays,
    PetAlone,
    DoseStyle,
    PlanesMinus,
    PlanesPlus,
    Open3d,
    SyncHere,
    KeyImage,
    DeleteMeasurement,
    Cine,
    /// A CT window preset, 1 to 5 (`CT_WINDOW_PRESETS`).
    WindowPreset(u8),
    TurnLeft,
    TurnRight,
    TurnUp,
    TurnDown,
    /// A standard 3D view, 1 to 6: anterior, posterior, right, left, head, feet.
    View(u8),
    BeamView,
    /// A tool of the toolbar (`Tool::is_toolbar`), no key by default.
    Tool(Tool),
}

const IMAGE: &[KeyContext] = &[KeyContext::Image];
const VOLUME: &[KeyContext] = &[KeyContext::Volume];
const BOTH: &[KeyContext] = &[KeyContext::Image, KeyContext::Volume];

/// French sources of the 3D views' names (`tr`).
const VIEW_LABELS: [&str; 6] = [
    "Vue antérieure",
    "Vue postérieure",
    "Vue droite",
    "Vue gauche",
    "Vue de la tête",
    "Vue des pieds",
];

impl KeyAction {
    /// Every action, in the order the settings and the popup list them.
    pub fn all() -> Vec<KeyAction> {
        use KeyAction::*;
        let mut all = vec![
            NextSlice,
            PreviousSlice,
            Cine,
            Reset,
            Invert,
            Open3d,
            SyncHere,
        ];
        all.extend((1..=5).map(WindowPreset));
        all.extend([
            Overlays,
            PetAlone,
            DoseStyle,
            PlanesMinus,
            PlanesPlus,
            KeyImage,
            DeleteMeasurement,
            TurnLeft,
            TurnRight,
            TurnUp,
            TurnDown,
        ]);
        all.extend((1..=6).map(View));
        all.push(BeamView);
        all.extend(
            crate::components::viewport::Tool::ALL
                .into_iter()
                .filter(|t| t.is_toolbar())
                .map(KeyAction::Tool),
        );
        all
    }

    /// Stable id, the preferences' (`"keys": {"invert": ["j"]}`) and the page's
    /// (`key-row-{id}`).
    pub fn id(self) -> String {
        use KeyAction::*;
        match self {
            NextSlice => "next-slice".into(),
            PreviousSlice => "previous-slice".into(),
            Reset => "reset".into(),
            Invert => "invert".into(),
            Overlays => "overlays".into(),
            PetAlone => "pet-alone".into(),
            DoseStyle => "dose-style".into(),
            PlanesMinus => "planes-minus".into(),
            PlanesPlus => "planes-plus".into(),
            Open3d => "open-3d".into(),
            SyncHere => "sync-here".into(),
            KeyImage => "key-image".into(),
            DeleteMeasurement => "delete-measurement".into(),
            Cine => "cine".into(),
            WindowPreset(n) => format!("wl-preset-{n}"),
            TurnLeft => "turn-left".into(),
            TurnRight => "turn-right".into(),
            TurnUp => "turn-up".into(),
            TurnDown => "turn-down".into(),
            View(n) => format!("view-{n}"),
            BeamView => "beam-view".into(),
            Tool(t) => format!("tool-{}", t.id()),
        }
    }

    pub fn from_id(id: &str) -> Option<KeyAction> {
        KeyAction::all().into_iter().find(|a| a.id() == id)
    }

    /// The contexts it acts in.
    pub fn contexts(self) -> &'static [KeyContext] {
        use KeyAction::*;
        match self {
            Reset | Overlays | DoseStyle | Open3d | KeyImage => BOTH,
            TurnLeft | TurnRight | TurnUp | TurnDown | View(_) | BeamView => VOLUME,
            _ => IMAGE,
        }
    }

    fn shares_context(self, other: KeyAction) -> bool {
        self.contexts().iter().any(|c| other.contexts().contains(c))
    }

    /// French source of its name (`tr`).
    pub fn label(self) -> &'static str {
        use KeyAction::*;
        match self {
            NextSlice => "Coupe suivante",
            PreviousSlice => "Coupe précédente",
            Reset => "Réinitialiser",
            Invert => "Inverser",
            Overlays => "Masquer ou montrer les superpositions",
            PetAlone => "TEP seule ou fusionnée",
            DoseStyle => "Dose : lavis ou isodoses",
            PlanesMinus => "Tourner les plans MPR de −5°",
            PlanesPlus => "Tourner les plans MPR de +5°",
            Open3d => "Rendu 3D",
            SyncHere => "Synchroniser ici, ou délier",
            KeyImage => "Image clé",
            DeleteMeasurement => "Supprimer la mesure choisie",
            Cine => "Ciné",
            WindowPreset(n) => CT_WINDOW_PRESETS
                .get(usize::from(n).wrapping_sub(1))
                .map_or("", |p| p.label),
            TurnLeft => "Tourner vers la gauche",
            TurnRight => "Tourner vers la droite",
            TurnUp => "Tourner vers le haut",
            TurnDown => "Tourner vers le bas",
            View(n) => VIEW_LABELS
                .get(usize::from(n).wrapping_sub(1))
                .copied()
                .unwrap_or(""),
            BeamView => "Vue du faisceau",
            Tool(t) => t.label(),
        }
    }

    /// Its keys before anyone changes them: those of the viewer before the table.
    pub fn default_keys(self) -> &'static [&'static str] {
        use KeyAction::*;
        match self {
            NextSlice | TurnDown => &["ArrowDown"],
            PreviousSlice | TurnUp => &["ArrowUp"],
            Reset => &["r"],
            Invert => &["i"],
            Overlays => &["f"],
            PetAlone => &["t"],
            DoseStyle => &["d"],
            PlanesMinus => &["["],
            PlanesPlus => &["]"],
            Open3d => &["v"],
            SyncHere => &["l"],
            KeyImage => &["k"],
            DeleteMeasurement => &["Delete", "Backspace"],
            Cine => &["Space"],
            WindowPreset(n) | View(n) => match n {
                1 => &["1"],
                2 => &["2"],
                3 => &["3"],
                4 => &["4"],
                5 => &["5"],
                6 => &["6"],
                _ => &[],
            },
            TurnLeft => &["ArrowLeft"],
            TurnRight => &["ArrowRight"],
            BeamView => &["b"],
            Tool(_) => &[],
        }
    }
}

/// Keys no action can take, and why (French sources).
pub fn reserved(key: &str) -> Option<&'static str> {
    Some(match key {
        "Escape" => "Échap ferme les dialogues et abandonne un tracé.",
        "Enter" => "Entrée ferme un tracé et valide les dialogues.",
        "Tab" => "Tab passe d'un contrôle à l'autre.",
        "?" => "? ouvre la liste des raccourcis.",
        _ => return None,
    })
}

/// Every reserved key's reason, for the translation test.
pub const RESERVED_REASONS: [&str; 4] = [
    "Échap ferme les dialogues et abandonne un tracé.",
    "Entrée ferme un tracé et valide les dialogues.",
    "Tab passe d'un contrôle à l'autre.",
    "? ouvre la liste des raccourcis.",
];

/// Why a key cannot be read (French source).
pub const UNREADABLE_KEY: &str = "Cette touche ne peut pas être lue : essayez-en une autre.";

/// `KeyboardEvent.key` as the table keeps it; `None` for what is not a key of its own
/// (a modifier alone, a dead key, an unidentified one).
pub fn normalize(key: &str) -> Option<String> {
    match key {
        "" | "Dead" | "Unidentified" | "Shift" | "Control" | "Alt" | "AltGraph" | "Meta"
        | "CapsLock" | "NumLock" | "ScrollLock" | "OS" | "Fn" | "FnLock" | "Hyper" | "Super"
        | "Symbol" | "SymbolLock" | "Process" | "Compose" => return None,
        " " | "Spacebar" => return Some("Space".into()),
        _ => {}
    }
    let mut chars = key.chars();
    let first = chars.next()?;
    if chars.next().is_none() {
        if first.is_control() || first.is_whitespace() {
            return None;
        }
        return Some(first.to_lowercase().collect());
    }
    // A named key (`ArrowUp`, `F2`, `PageDown`…).
    (key.len() <= 24 && key.chars().all(|c| c.is_ascii_alphanumeric())).then(|| key.to_owned())
}

/// A key as a `<kbd>` shows it in `lang`.
pub fn display_in(key: &str, lang: Lang) -> String {
    match key {
        "Space" => translate(lang, "Espace").to_owned(),
        "ArrowUp" => "↑".into(),
        "ArrowDown" => "↓".into(),
        "ArrowLeft" => "←".into(),
        "ArrowRight" => "→".into(),
        "Delete" => translate(lang, "Suppr").to_owned(),
        "Backspace" => "⌫".into(),
        "Home" => translate(lang, "Début").to_owned(),
        "End" => translate(lang, "Fin").to_owned(),
        "PageUp" => translate(lang, "Page préc.").to_owned(),
        "PageDown" => translate(lang, "Page suiv.").to_owned(),
        "Insert" => translate(lang, "Inser").to_owned(),
        "Escape" => translate(lang, "Échap").to_owned(),
        "Enter" => translate(lang, "Entrée").to_owned(),
        "Shift" => translate(lang, "Maj").to_owned(),
        "Ctrl" => "Ctrl".into(),
        // Pointer « keys » (`shortcuts::POINTER_TOKENS`).
        "Wheel" => translate(lang, "Molette").to_owned(),
        "Drag" => translate(lang, "Glisser").to_owned(),
        "Click" => translate(lang, "Clic").to_owned(),
        "DoubleClick" => translate(lang, "Double-clic").to_owned(),
        "TwoFingers" => translate(lang, "Deux doigts").to_owned(),
        "DoubleTap" => translate(lang, "Double tape").to_owned(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => k.to_owned(),
    }
}

/// [`display_in`] the current language (tracked).
pub fn display(key: &str) -> String {
    display_in(key, crate::i18n::lang())
}

/// The keys of every action, in `KeyAction::all`'s order (a list, not a map: fewer
/// generics in the app's module, and the order is the lists').
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    keys: Vec<(KeyAction, Vec<String>)>,
}

impl Default for Keymap {
    fn default() -> Keymap {
        Keymap {
            keys: KeyAction::all()
                .into_iter()
                .map(|a| {
                    (
                        a,
                        a.default_keys().iter().map(|k| (*k).to_owned()).collect(),
                    )
                })
                .collect(),
        }
    }
}

/// Checks overrides read from a file: known actions, at most two readable keys each, none
/// reserved, no key on two overridden actions of a shared context (the later one, by id,
/// dropped). The keys come back normalised.
pub fn validate_overrides(
    raw: &BTreeMap<String, Vec<String>>,
) -> (BTreeMap<String, Vec<String>>, Vec<Rejected>) {
    let mut kept: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut taken: Vec<(KeyAction, String)> = Vec::new();
    let mut rejected = Vec::new();
    'entries: for (id, keys) in raw {
        let field = format!("keys.{id}");
        let Some(action) = KeyAction::from_id(id) else {
            rejected.push(Rejected::new(field, reason::UNKNOWN_ACTION));
            continue;
        };
        if keys.len() > 2 {
            rejected.push(Rejected::new(field, reason::TOO_MANY_KEYS));
            continue;
        }
        let mut normalized = Vec::new();
        for key in keys {
            let Some(k) = normalize(key) else {
                rejected.push(Rejected::new(field, reason::BAD_KEY));
                continue 'entries;
            };
            if reserved(&k).is_some() {
                rejected.push(Rejected::new(field, reason::RESERVED_KEY));
                continue 'entries;
            }
            if taken
                .iter()
                .any(|(other, held)| *held == k && other.shares_context(action))
            {
                rejected.push(Rejected::new(field, reason::KEY_TAKEN));
                continue 'entries;
            }
            if !normalized.contains(&k) {
                normalized.push(k);
            }
        }
        taken.extend(normalized.iter().map(|k| (action, k.clone())));
        kept.insert(id.clone(), normalized);
    }
    (kept, rejected)
}

impl Keymap {
    /// The application's keys with `overrides` on top.
    pub fn with_overrides(overrides: &BTreeMap<String, Vec<String>>) -> (Keymap, Vec<Rejected>) {
        Keymap::default().overlay(overrides)
    }

    /// These keys with `overrides` on top: each overridden action takes its keys, and
    /// takes them from the actions that are not overridden.
    pub fn overlay(&self, overrides: &BTreeMap<String, Vec<String>>) -> (Keymap, Vec<Rejected>) {
        let (kept, rejected) = validate_overrides(overrides);
        let mut out = self.clone();
        let overridden: Vec<(KeyAction, Vec<String>)> = kept
            .into_iter()
            .filter_map(|(id, keys)| Some((KeyAction::from_id(&id)?, keys)))
            .collect();
        for (action, keys) in &overridden {
            *out.slot(*action) = keys.clone();
        }
        for (action, keys) in &overridden {
            for (other, held) in out.keys.iter_mut() {
                if other == action
                    || overridden.iter().any(|(o, _)| o == other)
                    || !other.shares_context(*action)
                {
                    continue;
                }
                held.retain(|k| !keys.contains(k));
            }
        }
        (out, rejected)
    }

    /// The actions whose keys differ from `base`'s, with their keys (empty: none).
    pub fn diff(&self, base: &Keymap) -> BTreeMap<String, Vec<String>> {
        self.keys
            .iter()
            .filter(|(a, keys)| base.keys(*a) != keys.as_slice())
            .map(|(a, keys)| (a.id(), keys.clone()))
            .collect()
    }

    /// Deviations from the application's keys.
    pub fn overrides(&self) -> BTreeMap<String, Vec<String>> {
        self.diff(&Keymap::default())
    }

    /// The action `key` (`KeyboardEvent.key` as it comes) triggers in `context`.
    pub fn action(&self, context: KeyContext, key: &str) -> Option<KeyAction> {
        let find = |k: &str| {
            self.keys
                .iter()
                .find(|(a, keys)| a.contexts().contains(&context) && keys.iter().any(|h| h == k))
                .map(|(a, _)| *a)
        };
        let k = normalize(key)?;
        find(&k).or_else(|| match k.as_str() {
            // Shift + `[` / `]` on a QWERTY keyboard: the 15° steps of the MPR planes.
            "{" => find("["),
            "}" => find("]"),
            _ => None,
        })
    }

    pub fn keys(&self, action: KeyAction) -> &[String] {
        self.keys
            .iter()
            .find(|(a, _)| *a == action)
            .map_or(&[], |(_, keys)| keys.as_slice())
    }

    /// The keys of `action`, to change.
    fn slot(&mut self, action: KeyAction) -> &mut Vec<String> {
        let at = match self.keys.iter().position(|(a, _)| *a == action) {
            Some(at) => at,
            None => {
                self.keys.push((action, Vec::new()));
                self.keys.len() - 1
            }
        };
        &mut self.keys[at].1
    }

    /// Takes `key` from every other action of a context `action` lives in; those actions.
    fn take(&mut self, action: KeyAction, key: &str) -> Vec<KeyAction> {
        let mut losers = Vec::new();
        for (other, held) in self.keys.iter_mut() {
            if *other != action && other.shares_context(action) && held.iter().any(|h| h == key) {
                held.retain(|h| h != key);
                losers.push(*other);
            }
        }
        losers
    }

    /// Gives `key` to `action` (in place of its first key, or as a second one if `add`);
    /// the actions it was taken from. `Err`: why the key cannot be taken (French source).
    pub fn assign(
        &mut self,
        action: KeyAction,
        key: &str,
        add: bool,
    ) -> Result<Vec<KeyAction>, &'static str> {
        let k = normalize(key).ok_or(UNREADABLE_KEY)?;
        if let Some(why) = reserved(&k) {
            return Err(why);
        }
        if self.keys(action).contains(&k) {
            return Ok(Vec::new());
        }
        let losers = self.take(action, &k);
        let held = self.slot(action);
        match (add, held.len()) {
            (true, 0 | 1) | (false, 0) => held.push(k),
            (true, _) => held[1] = k,
            (false, _) => held[0] = k,
        }
        Ok(losers)
    }

    /// `action` without any key.
    pub fn clear(&mut self, action: KeyAction) {
        self.slot(action).clear();
    }

    /// `action`'s keys of `base` again; the actions they were taken from.
    pub fn restore(&mut self, action: KeyAction, base: &Keymap) -> Vec<KeyAction> {
        let keys = base.keys(action).to_vec();
        let mut losers = Vec::new();
        for k in &keys {
            for l in self.take(action, k) {
                if !losers.contains(&l) {
                    losers.push(l);
                }
            }
        }
        *self.slot(action) = keys;
        losers
    }

    /// Its keys as shown in `lang`: `"R"`, `"Suppr / ⌫"`; `None` without any.
    pub fn hint_in(&self, action: KeyAction, lang: Lang) -> Option<String> {
        let keys = self.keys(action);
        (!keys.is_empty()).then(|| {
            keys.iter()
                .map(|k| display_in(k, lang))
                .collect::<Vec<_>>()
                .join(" / ")
        })
    }

    /// [`Keymap::hint_in`] the current language (tracked).
    pub fn hint(&self, action: KeyAction) -> Option<String> {
        self.hint_in(action, crate::i18n::lang())
    }
}

/// `label` followed by « (key) » when `action` has one.
pub fn with_key(label: &str, keymap: &Keymap, action: KeyAction) -> String {
    match keymap.hint(action) {
        Some(hint) => format!("{label} ({hint})"),
        None => label.to_owned(),
    }
}

/// `label` (French source) in the current language, followed by the key of `action` in
/// force: a tooltip that follows a new key at once (tracked).
pub fn hinted(label: &'static str, action: KeyAction) -> String {
    crate::preferences::with_keymap(|keymap| with_key(crate::i18n::tr(label), keymap, action))
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyAction::*;
    use KeyContext::{Image, Volume};

    #[test]
    fn default_keys_are_todays() {
        let km = Keymap::default();
        // Copied from the handler of `pages/viewer.rs` and `vrt::key_action` before the table.
        let today = [
            (Image, "ArrowDown", Some(NextSlice)),
            (Image, "ArrowUp", Some(PreviousSlice)),
            (Image, "r", Some(Reset)),
            (Image, "R", Some(Reset)),
            (Image, "f", Some(Overlays)),
            (Image, "F", Some(Overlays)),
            (Image, "t", Some(PetAlone)),
            (Image, "T", Some(PetAlone)),
            (Image, "d", Some(DoseStyle)),
            (Image, "D", Some(DoseStyle)),
            (Image, "i", Some(Invert)),
            (Image, "I", Some(Invert)),
            (Image, "[", Some(PlanesMinus)),
            (Image, "]", Some(PlanesPlus)),
            (Image, "{", Some(PlanesMinus)),
            (Image, "}", Some(PlanesPlus)),
            (Image, "v", Some(Open3d)),
            (Image, "V", Some(Open3d)),
            (Image, "l", Some(SyncHere)),
            (Image, "L", Some(SyncHere)),
            (Image, "k", Some(KeyImage)),
            (Image, "K", Some(KeyImage)),
            (Image, "Delete", Some(DeleteMeasurement)),
            (Image, "Backspace", Some(DeleteMeasurement)),
            (Image, " ", Some(Cine)),
            (Image, "1", Some(WindowPreset(1))),
            (Image, "2", Some(WindowPreset(2))),
            (Image, "3", Some(WindowPreset(3))),
            (Image, "4", Some(WindowPreset(4))),
            (Image, "5", Some(WindowPreset(5))),
            (Image, "6", None),
            (Image, "x", None),
            (Image, "b", None),
            (Image, "Escape", None),
            (Image, "ArrowLeft", None),
            (Volume, "v", Some(Open3d)),
            (Volume, "K", Some(KeyImage)),
            (Volume, "f", Some(Overlays)),
            (Volume, "D", Some(DoseStyle)),
            (Volume, "b", Some(BeamView)),
            (Volume, "B", Some(BeamView)),
            (Volume, "r", Some(Reset)),
            (Volume, "R", Some(Reset)),
            (Volume, "ArrowLeft", Some(TurnLeft)),
            (Volume, "ArrowRight", Some(TurnRight)),
            (Volume, "ArrowUp", Some(TurnUp)),
            (Volume, "ArrowDown", Some(TurnDown)),
            (Volume, "1", Some(View(1))),
            (Volume, "2", Some(View(2))),
            (Volume, "3", Some(View(3))),
            (Volume, "4", Some(View(4))),
            (Volume, "5", Some(View(5))),
            (Volume, "6", Some(View(6))),
            (Volume, "t", None),
            (Volume, "i", None),
            (Volume, " ", None),
            (Volume, "Delete", None),
            (Volume, "Escape", None),
        ];
        for (context, key, expected) in today {
            assert_eq!(km.action(context, key), expected, "{context:?} {key:?}");
        }
    }

    #[test]
    fn same_key_two_contexts() {
        let km = Keymap::default();
        assert_eq!(km.action(Image, "ArrowDown"), Some(NextSlice));
        assert_eq!(km.action(Volume, "ArrowDown"), Some(TurnDown));
        assert_eq!(km.action(Image, "1"), Some(WindowPreset(1)));
        assert_eq!(km.action(Volume, "1"), Some(View(1)));
    }

    #[test]
    fn assign_takes_the_key_from_the_other_action() {
        let mut km = Keymap::default();
        assert_eq!(km.assign(Invert, "k", false), Ok(vec![KeyImage]));
        assert_eq!(km.action(Image, "k"), Some(Invert));
        assert!(km.keys(KeyImage).is_empty());
        assert_eq!(km.action(Image, "i"), None);
        // In 3D, `k` now does nothing: the key image lost it everywhere.
        assert_eq!(km.action(Volume, "k"), None);
        // Again: nothing taken.
        assert_eq!(km.assign(Invert, "K", false), Ok(vec![]));
        // A second key.
        assert_eq!(km.assign(Invert, "j", true), Ok(vec![]));
        assert_eq!(km.keys(Invert), ["k", "j"]);
        assert_eq!(km.assign(Invert, "u", true), Ok(vec![]));
        assert_eq!(km.keys(Invert), ["k", "u"]);
        km.clear(Invert);
        assert!(km.keys(Invert).is_empty());
    }

    #[test]
    fn shared_action_conflicts_in_both_contexts() {
        let mut km = Keymap::default();
        assert_eq!(km.assign(Reset, "b", false), Ok(vec![BeamView]));
        assert_eq!(km.action(Volume, "b"), Some(Reset));
        let mut km = Keymap::default();
        assert_eq!(
            km.assign(Tool(crate::components::viewport::Tool::Length), "b", false),
            Ok(vec![])
        );
        assert_eq!(km.action(Volume, "b"), Some(BeamView));
        assert_eq!(
            km.action(Image, "B"),
            Some(Tool(crate::components::viewport::Tool::Length))
        );
        // A shared action may take a key from one action per context.
        let mut km = Keymap::default();
        assert_eq!(
            km.assign(Reset, "1", false),
            Ok(vec![WindowPreset(1), View(1)])
        );
    }

    #[test]
    fn restore_gives_back_the_base_keys() {
        let base = Keymap::default();
        let mut km = base.clone();
        km.assign(Invert, "k", false).unwrap();
        assert_eq!(km.restore(KeyImage, &base), vec![Invert]);
        assert_eq!(km.keys(KeyImage), ["k"]);
        assert!(km.keys(Invert).is_empty());
        assert_eq!(km.restore(Invert, &base), vec![]);
        assert_eq!(km, base);
    }

    #[test]
    fn reserved_and_dead_keys_are_refused() {
        for key in [
            "Escape",
            "Enter",
            "Tab",
            "?",
            "Dead",
            "Unidentified",
            "Shift",
            "",
        ] {
            let mut km = Keymap::default();
            assert!(km.assign(Invert, key, false).is_err(), "{key}");
            assert_eq!(km, Keymap::default());
        }
    }

    #[test]
    fn overrides_round_trip() {
        let mut km = Keymap::default();
        km.assign(Invert, "k", false).unwrap();
        km.assign(Tool(crate::components::viewport::Tool::Length), "m", false)
            .unwrap();
        let overrides = km.overrides();
        assert_eq!(
            overrides.keys().map(String::as_str).collect::<Vec<_>>(),
            ["invert", "key-image", "tool-length"]
        );
        let (back, rejected) = Keymap::with_overrides(&overrides);
        assert_eq!(rejected, []);
        assert_eq!(back, km);
        assert!(Keymap::default().overrides().is_empty());
        // A hand-written file giving `k` to `invert` alone: the key image loses it.
        let only: BTreeMap<String, Vec<String>> = [("invert".into(), vec!["K".into()])].into();
        let (km, rejected) = Keymap::with_overrides(&only);
        assert_eq!(rejected, []);
        assert_eq!(km.action(Image, "k"), Some(Invert));
        assert!(km.keys(KeyImage).is_empty());
    }

    #[test]
    fn with_overrides_drops_bad_entries() {
        let raw: BTreeMap<String, Vec<String>> = [
            ("tool-brush".into(), vec!["x".into()]),
            ("dance".into(), vec!["x".into()]),
            ("invert".into(), vec!["a".into(), "b".into(), "c".into()]),
            ("reset".into(), vec!["Escape".into()]),
            ("cine".into(), vec!["Dead".into()]),
            ("open-3d".into(), vec!["j".into()]),
            ("sync-here".into(), vec!["j".into()]),
            ("turn-left".into(), vec!["j".into()]),
        ]
        .into();
        let (km, rejected) = Keymap::with_overrides(&raw);
        let got: Vec<(&str, &str)> = rejected
            .iter()
            .map(|r| (r.field.as_str(), r.reason))
            .collect();
        assert_eq!(
            got,
            [
                ("keys.cine", reason::BAD_KEY),
                ("keys.dance", reason::UNKNOWN_ACTION),
                ("keys.invert", reason::TOO_MANY_KEYS),
                ("keys.reset", reason::RESERVED_KEY),
                ("keys.sync-here", reason::KEY_TAKEN),
                ("keys.tool-brush", reason::UNKNOWN_ACTION),
                ("keys.turn-left", reason::KEY_TAKEN),
            ]
        );
        // `open-3d` (both contexts) kept `j`: `sync-here` (2D) and `turn-left` (3D), later
        // by id, collide with it.
        assert_eq!(km.action(Image, "j"), Some(Open3d));
        assert_eq!(km.keys(Cine), ["Space"]);
        assert_eq!(km.keys(Reset), ["r"]);
    }

    #[test]
    fn hints() {
        let km = Keymap::default();
        assert_eq!(km.hint_in(Reset, Lang::Fr).as_deref(), Some("R"));
        assert_eq!(
            km.hint_in(DeleteMeasurement, Lang::Fr).as_deref(),
            Some("Suppr / ⌫")
        );
        assert_eq!(km.hint_in(Cine, Lang::En).as_deref(), Some("Space"));
        assert_eq!(km.hint_in(PlanesMinus, Lang::Fr).as_deref(), Some("["));
        assert_eq!(
            km.hint_in(Tool(crate::components::viewport::Tool::Length), Lang::Fr),
            None
        );
    }

    #[test]
    fn ids_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for a in KeyAction::all() {
            assert_eq!(KeyAction::from_id(&a.id()), Some(a));
            assert!(seen.insert(a.id()), "{} twice", a.id());
            assert!(!a.label().is_empty(), "{a:?}");
        }
        assert_eq!(KeyAction::from_id("tool-brush"), None);
        assert_eq!(KeyAction::from_id("wl-preset-6"), None);
    }

    #[test]
    fn normalize_keys() {
        assert_eq!(normalize("R").as_deref(), Some("r"));
        assert_eq!(normalize(" ").as_deref(), Some("Space"));
        assert_eq!(normalize("&").as_deref(), Some("&"));
        assert_eq!(normalize("É").as_deref(), Some("é"));
        assert_eq!(normalize("ArrowUp").as_deref(), Some("ArrowUp"));
        assert_eq!(normalize("F2").as_deref(), Some("F2"));
        assert_eq!(normalize("Dead"), None);
        assert_eq!(normalize("Control"), None);
        assert_eq!(normalize("a b"), None);
    }

    #[test]
    fn labels_and_key_names_are_translated() {
        let mut texts: Vec<&str> = KeyAction::all().into_iter().map(KeyAction::label).collect();
        texts.extend(RESERVED_REASONS);
        texts.push(UNREADABLE_KEY);
        texts.extend([
            "Espace",
            "Suppr",
            "Début",
            "Fin",
            "Page préc.",
            "Page suiv.",
            "Inser",
            "Échap",
            "Entrée",
            "Maj",
        ]);
        for text in texts {
            assert!(crate::i18n::has_english(text), "{text} not in EN");
        }
        for key in ["Escape", "Enter", "Tab", "?"] {
            assert!(RESERVED_REASONS.contains(&reserved(key).unwrap()));
        }
    }
}
