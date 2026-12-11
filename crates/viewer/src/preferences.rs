//! User preferences (BF-28): what each reader finds again from one session to the next.
//!
//! Three layers, the later winning field by field: the application's values, the site's
//! (`preferences` of `config.json`) and the user's own choices. Only what someone chose is
//! stored (`Option` fields, keys as deviations), so a default changed later by the site or
//! by a release reaches those who never touched it, and a reset is erasing the record.
//!
//! The user's choices live in this browser's `localStorage`, one record per user
//! (`storage_key`: the same identity as the reading drafts, `CurrentUser::id`, else
//! `anonyme`): OxideViewer has no server of its own, the PACS keeps no preferences and the
//! OIDC provider only gives an identity. Export and import (`export_json`, `from_json`)
//! carry them from one workstation to another. The language stays apart (`i18n`): it is
//! chosen before anyone signs in.
//!
//! Everything read (stored, imported or the site's) is checked field by field: an invalid
//! setting is dropped and named (`Rejected`), the others are kept.

use std::collections::BTreeMap;

use leptos::prelude::*;
use oxideviewer_core::image::{VoiFunction, VoiWindow};
use oxideviewer_core::vrt::{Modality3d, default_preset, preset_modality, presets_for};
use serde_json::{Map, Value, json};

use crate::components::viewport::Tool;
use crate::keymap::{self, Keymap};

/// Version of the record; a later one is refused whole.
pub const VERSION: u64 = 1;
/// Largest text read (an imported file, a stored record).
pub const MAX_IMPORT_BYTES: usize = 64 * 1024;

/// Modalities whose images never take a preferred window: the PET opens in SUV and the
/// dose in % of its reference, the others are not grey images.
pub const REFUSED_WINDOW_MODALITIES: [&str; 23] = [
    "PT", "RTDOSE", "SM", "SEG", "RTSTRUCT", "RTPLAN", "RTRECORD", "SR", "KO", "PR", "DOC", "ANN",
    "REG", "FID", "ECG", "HD", "EPS", "AU", "RESP", "EEG", "EMG", "EOG", "POS",
];

/// Modalities the « Affichage » tab offers.
pub const OFFERED_WINDOW_MODALITIES: [&str; 10] =
    ["CT", "MR", "CR", "DX", "MG", "NM", "XA", "RF", "US", "OT"];

/// Why a setting was dropped (French sources, translated where shown).
pub mod reason {
    pub const NOT_AN_OBJECT: &str = "valeur invalide";
    pub const BAD_MODALITY: &str = "modalité invalide";
    pub const NO_WINDOW: &str = "modalité sans fenêtre";
    pub const BAD_WINDOW: &str = "fenêtre invalide";
    pub const UNKNOWN_TOOL: &str = "outil inconnu";
    pub const TOOL_NOT_ALLOWED: &str = "outil non admis à l'ouverture";
    pub const BAD_OPACITY: &str = "opacité hors de [0, 1]";
    pub const UNKNOWN_PRESET: &str = "préréglage inconnu";
    pub const OTHER_MODALITY_PRESET: &str = "préréglage d'une autre modalité";
    pub const UNKNOWN_ACTION: &str = "action inconnue";
    pub const TOO_MANY_KEYS: &str = "plus de deux touches";
    pub const BAD_KEY: &str = "touche invalide";
    pub const RESERVED_KEY: &str = "touche réservée";
    pub const KEY_TAKEN: &str = "touche déjà prise";

    /// Every reason, for the translation test.
    pub const ALL: [&str; 14] = [
        NOT_AN_OBJECT,
        BAD_MODALITY,
        NO_WINDOW,
        BAD_WINDOW,
        UNKNOWN_TOOL,
        TOOL_NOT_ALLOWED,
        BAD_OPACITY,
        UNKNOWN_PRESET,
        OTHER_MODALITY_PRESET,
        UNKNOWN_ACTION,
        TOO_MANY_KEYS,
        BAD_KEY,
        RESERVED_KEY,
        KEY_TAKEN,
    ];
}

/// Why a whole text was refused (French sources).
pub mod refusal {
    pub const TOO_LARGE: &str = "Fichier trop gros pour des préférences.";
    pub const NOT_PREFERENCES: &str = "Ce n'est pas un fichier de préférences OxideViewer.";
    pub const FUTURE_VERSION: &str = "Préférences d'une version plus récente d'OxideViewer.";

    pub const ALL: [&str; 3] = [TOO_LARGE, NOT_PREFERENCES, FUTURE_VERSION];
}

/// A window chosen for a modality, in modality values (HU for a CT).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DefaultWindow {
    pub center: f64,
    pub width: f64,
}

impl DefaultWindow {
    pub fn window(self) -> VoiWindow {
        VoiWindow {
            center: self.center,
            width: self.width,
            function: VoiFunction::Linear,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncPrefs {
    pub slices: Option<bool>,
    pub window: Option<bool>,
    pub reference_lines: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SegPrefs {
    pub opacity: Option<f32>,
    pub outline: Option<bool>,
}

/// How images are drawn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayPrefs {
    /// Images and their PET and dose overlays interpolated between pixels (bilinear);
    /// `false`: each pixel drawn as a square (nearest neighbour).
    pub smooth: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VrtPrefs {
    pub ct: Option<String>,
    pub mr: Option<String>,
}

/// What the user (or the site) chose; everything else is the default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Preferences {
    /// Opening window per modality (upper case); `None`: the file's, chosen against a
    /// window of the site.
    pub windows: BTreeMap<String, Option<DefaultWindow>>,
    /// A tool id (`Tool::id`), one of `Tool::is_default_candidate`.
    pub tool: Option<String>,
    pub sync: SyncPrefs,
    pub segmentation: SegPrefs,
    pub display: DisplayPrefs,
    pub vrt: VrtPrefs,
    /// Action id → normalised keys, deviations from the layer below.
    pub keys: BTreeMap<String, Vec<String>>,
}

/// A setting dropped while reading, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Rejected {
    /// Its place in the JSON: `windows.CT`, `tool`, `keys.reset`…
    pub field: String,
    /// French source, translated where shown.
    pub reason: &'static str,
}

impl Rejected {
    pub fn new(field: impl Into<String>, reason: &'static str) -> Rejected {
        Rejected {
            field: field.into(),
            reason,
        }
    }
}

/// `modality` as a key of `windows`: trimmed, upper case, `^[A-Z]{2,8}$`.
pub fn normalize_modality(modality: &str) -> Option<String> {
    let m = modality.trim().to_ascii_uppercase();
    ((2..=8).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_uppercase())).then_some(m)
}

/// Whether images of `modality` (normalised) may take a preferred window.
pub fn window_allowed(modality: &str) -> bool {
    !REFUSED_WINDOW_MODALITIES.contains(&modality)
}

fn read_window(value: &Value) -> Option<DefaultWindow> {
    let center = value.get("center")?.as_f64()?;
    let width = value.get("width")?.as_f64()?;
    (center.is_finite() && width.is_finite() && width > 0.0)
        .then_some(DefaultWindow { center, width })
}

/// A boolean field of `object`, or its rejection.
fn read_bool(
    object: &Map<String, Value>,
    key: &str,
    field: &str,
    rejected: &mut Vec<Rejected>,
) -> Option<bool> {
    match object.get(key)? {
        Value::Bool(b) => Some(*b),
        Value::Null => None,
        _ => {
            rejected.push(Rejected::new(field, reason::NOT_AN_OBJECT));
            None
        }
    }
}

/// The 3D preset of `modality` in `value`, or its rejection.
fn read_preset(
    value: Option<&Value>,
    modality: Modality3d,
    field: &str,
    rejected: &mut Vec<Rejected>,
) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::String(id) => match preset_modality(id) {
            Some(m) if m == modality => Some(id.clone()),
            Some(_) => {
                rejected.push(Rejected::new(field, reason::OTHER_MODALITY_PRESET));
                None
            }
            None => {
                rejected.push(Rejected::new(field, reason::UNKNOWN_PRESET));
                None
            }
        },
        _ => {
            rejected.push(Rejected::new(field, reason::NOT_AN_OBJECT));
            None
        }
    }
}

impl Preferences {
    /// Reads a text (stored, imported or `config.json`'s section): what is valid, and
    /// what was dropped. `Err` (a `refusal`): too large, not a JSON object, a later version.
    pub fn from_json(text: &str) -> Result<(Preferences, Vec<Rejected>), &'static str> {
        if text.len() > MAX_IMPORT_BYTES {
            return Err(refusal::TOO_LARGE);
        }
        let value: Value = serde_json::from_str(text).map_err(|_| refusal::NOT_PREFERENCES)?;
        Preferences::from_value(&value)
    }

    /// [`Preferences::from_json`] on a parsed value.
    pub fn from_value(value: &Value) -> Result<(Preferences, Vec<Rejected>), &'static str> {
        let object = value.as_object().ok_or(refusal::NOT_PREFERENCES)?;
        match object.get("version") {
            None => {}
            Some(v) => match v.as_u64() {
                Some(VERSION) => {}
                Some(n) if n > VERSION => return Err(refusal::FUTURE_VERSION),
                _ => return Err(refusal::NOT_PREFERENCES),
            },
        }
        let mut prefs = Preferences::default();
        let mut rejected = Vec::new();

        match object.get("windows") {
            None | Some(Value::Null) => {}
            Some(Value::Object(windows)) => {
                for (key, value) in windows {
                    let Some(modality) = normalize_modality(key) else {
                        rejected.push(Rejected::new(
                            format!("windows.{key}"),
                            reason::BAD_MODALITY,
                        ));
                        continue;
                    };
                    let field = format!("windows.{modality}");
                    if !window_allowed(&modality) {
                        rejected.push(Rejected::new(field, reason::NO_WINDOW));
                        continue;
                    }
                    if value.is_null() {
                        prefs.windows.insert(modality, None);
                        continue;
                    }
                    match read_window(value) {
                        Some(w) => {
                            prefs.windows.insert(modality, Some(w));
                        }
                        None => rejected.push(Rejected::new(field, reason::BAD_WINDOW)),
                    }
                }
            }
            Some(_) => rejected.push(Rejected::new("windows", reason::NOT_AN_OBJECT)),
        }

        match object.get("tool") {
            None | Some(Value::Null) => {}
            Some(Value::String(id)) => match Tool::from_id(id) {
                Some(t) if t.is_default_candidate() => prefs.tool = Some(id.clone()),
                Some(_) => rejected.push(Rejected::new("tool", reason::TOOL_NOT_ALLOWED)),
                None => rejected.push(Rejected::new("tool", reason::UNKNOWN_TOOL)),
            },
            Some(_) => rejected.push(Rejected::new("tool", reason::NOT_AN_OBJECT)),
        }

        match object.get("sync") {
            None | Some(Value::Null) => {}
            Some(Value::Object(sync)) => {
                prefs.sync.slices = read_bool(sync, "slices", "sync.slices", &mut rejected);
                prefs.sync.window = read_bool(sync, "window", "sync.window", &mut rejected);
                prefs.sync.reference_lines =
                    read_bool(sync, "referenceLines", "sync.referenceLines", &mut rejected);
            }
            Some(_) => rejected.push(Rejected::new("sync", reason::NOT_AN_OBJECT)),
        }

        match object.get("segmentation") {
            None | Some(Value::Null) => {}
            Some(Value::Object(seg)) => {
                match seg.get("opacity") {
                    None | Some(Value::Null) => {}
                    Some(v) => match v.as_f64() {
                        Some(o) if (0.0..=1.0).contains(&o) => {
                            prefs.segmentation.opacity = Some(o as f32);
                        }
                        Some(_) => rejected
                            .push(Rejected::new("segmentation.opacity", reason::BAD_OPACITY)),
                        None => rejected
                            .push(Rejected::new("segmentation.opacity", reason::NOT_AN_OBJECT)),
                    },
                }
                prefs.segmentation.outline =
                    read_bool(seg, "outline", "segmentation.outline", &mut rejected);
            }
            Some(_) => rejected.push(Rejected::new("segmentation", reason::NOT_AN_OBJECT)),
        }

        match object.get("display") {
            None | Some(Value::Null) => {}
            Some(Value::Object(display)) => {
                prefs.display.smooth =
                    read_bool(display, "smooth", "display.smooth", &mut rejected);
            }
            Some(_) => rejected.push(Rejected::new("display", reason::NOT_AN_OBJECT)),
        }

        match object.get("vrt") {
            None | Some(Value::Null) => {}
            Some(Value::Object(vrt)) => {
                prefs.vrt.ct = read_preset(vrt.get("ct"), Modality3d::Ct, "vrt.ct", &mut rejected);
                prefs.vrt.mr = read_preset(vrt.get("mr"), Modality3d::Mr, "vrt.mr", &mut rejected);
            }
            Some(_) => rejected.push(Rejected::new("vrt", reason::NOT_AN_OBJECT)),
        }

        match object.get("keys") {
            None | Some(Value::Null) => {}
            Some(Value::Object(keys)) => {
                let mut raw = BTreeMap::new();
                for (id, value) in keys {
                    let strings = value.as_array().and_then(|a| {
                        a.iter()
                            .map(|k| k.as_str().map(str::to_owned))
                            .collect::<Option<Vec<String>>>()
                    });
                    match strings {
                        Some(list) => {
                            raw.insert(id.clone(), list);
                        }
                        None => rejected
                            .push(Rejected::new(format!("keys.{id}"), reason::NOT_AN_OBJECT)),
                    }
                }
                let (kept, dropped) = keymap::validate_overrides(&raw);
                prefs.keys = kept;
                rejected.extend(dropped);
            }
            Some(_) => rejected.push(Rejected::new("keys", reason::NOT_AN_OBJECT)),
        }

        Ok((prefs, rejected))
    }

    fn to_value(&self) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("version".into(), json!(VERSION));
        if !self.windows.is_empty() {
            let windows: Map<String, Value> = self
                .windows
                .iter()
                .map(|(m, w)| {
                    let value = match w {
                        Some(w) => json!({ "center": w.center, "width": w.width }),
                        None => Value::Null,
                    };
                    (m.clone(), value)
                })
                .collect();
            out.insert("windows".into(), Value::Object(windows));
        }
        if let Some(tool) = &self.tool {
            out.insert("tool".into(), json!(tool));
        }
        let mut sync = Map::new();
        for (key, value) in [
            ("slices", self.sync.slices),
            ("window", self.sync.window),
            ("referenceLines", self.sync.reference_lines),
        ] {
            if let Some(v) = value {
                sync.insert(key.into(), json!(v));
            }
        }
        if !sync.is_empty() {
            out.insert("sync".into(), Value::Object(sync));
        }
        let mut seg = Map::new();
        if let Some(o) = self.segmentation.opacity {
            // Two decimals: an f32 written as f64 would carry its binary tail.
            seg.insert(
                "opacity".into(),
                json!((f64::from(o) * 100.0).round() / 100.0),
            );
        }
        if let Some(v) = self.segmentation.outline {
            seg.insert("outline".into(), json!(v));
        }
        if !seg.is_empty() {
            out.insert("segmentation".into(), Value::Object(seg));
        }
        if let Some(v) = self.display.smooth {
            out.insert("display".into(), json!({ "smooth": v }));
        }
        let mut vrt = Map::new();
        if let Some(p) = &self.vrt.ct {
            vrt.insert("ct".into(), json!(p));
        }
        if let Some(p) = &self.vrt.mr {
            vrt.insert("mr".into(), json!(p));
        }
        if !vrt.is_empty() {
            out.insert("vrt".into(), Value::Object(vrt));
        }
        if !self.keys.is_empty() {
            out.insert("keys".into(), json!(self.keys));
        }
        out
    }

    /// The stored record: `{"version":1,…}`, empty fields left out.
    pub fn to_json(&self) -> String {
        Value::Object(self.to_value()).to_string()
    }

    /// The exported file: the user's choices and `exportedAt`, indented.
    pub fn export_json(&self, exported_at: &str) -> String {
        let mut out = self.to_value();
        out.insert("exportedAt".into(), json!(exported_at));
        serde_json::to_string_pretty(&Value::Object(out)).unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        *self == Preferences::default()
    }

    /// How many settings it holds (a window, a key list… each count one), for the
    /// import's message.
    pub fn count(&self) -> usize {
        let options = [
            self.tool.is_some(),
            self.sync.slices.is_some(),
            self.sync.window.is_some(),
            self.sync.reference_lines.is_some(),
            self.segmentation.opacity.is_some(),
            self.segmentation.outline.is_some(),
            self.display.smooth.is_some(),
            self.vrt.ct.is_some(),
            self.vrt.mr.is_some(),
        ];
        self.windows.len() + self.keys.len() + options.iter().filter(|o| **o).count()
    }
}

/// The application's values.
pub const APP_TOOL: Tool = Tool::WindowLevel;
pub const APP_SYNC_SLICES: bool = false;
pub const APP_SYNC_VOI: bool = false;
pub const APP_REFERENCE_LINES: bool = true;
pub const APP_SEG_OPACITY: f32 = 0.5;
pub const APP_SEG_OUTLINE: bool = true;
pub const APP_SMOOTH: bool = true;

/// The effective values: application < site < user.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub windows: BTreeMap<String, DefaultWindow>,
    pub tool: Tool,
    pub sync_slices: bool,
    pub sync_voi: bool,
    pub reference_lines: bool,
    pub seg_opacity: f32,
    pub seg_outline: bool,
    /// Images interpolated between pixels (`false`: « Pixels nets »).
    pub smooth: bool,
    pub vrt_ct: &'static str,
    pub vrt_mr: &'static str,
    /// The keys in force.
    pub keymap: Keymap,
    /// The keys below the user's: the application's with the site's deviations; what the
    /// user's deviations are taken against.
    pub site_keymap: Keymap,
}

impl Default for Resolved {
    fn default() -> Resolved {
        Resolved::from_layers(&Preferences::default(), &Preferences::default())
    }
}

/// A preset id of `modality` as the `'static` id of its table, else its default.
fn static_preset(id: Option<&str>, modality: Modality3d) -> &'static str {
    id.and_then(|id| presets_for(modality).into_iter().find(|p| p.id == id))
        .map_or_else(|| default_preset(modality), |p| p.id)
}

impl Resolved {
    pub fn from_layers(site: &Preferences, user: &Preferences) -> Resolved {
        let mut windows = BTreeMap::new();
        for layer in [site, user] {
            for (modality, window) in &layer.windows {
                match window {
                    Some(w) => windows.insert(modality.clone(), *w),
                    None => windows.remove(modality),
                };
            }
        }
        let tool = user
            .tool
            .as_deref()
            .or(site.tool.as_deref())
            .and_then(Tool::from_id)
            .filter(|t| t.is_default_candidate())
            .unwrap_or(APP_TOOL);
        let pick = |u: Option<bool>, s: Option<bool>, app: bool| u.or(s).unwrap_or(app);
        let site_keymap = Keymap::default().overlay(&site.keys).0;
        let keymap = site_keymap.overlay(&user.keys).0;
        Resolved {
            windows,
            tool,
            sync_slices: pick(user.sync.slices, site.sync.slices, APP_SYNC_SLICES),
            sync_voi: pick(user.sync.window, site.sync.window, APP_SYNC_VOI),
            reference_lines: pick(
                user.sync.reference_lines,
                site.sync.reference_lines,
                APP_REFERENCE_LINES,
            ),
            seg_opacity: user
                .segmentation
                .opacity
                .or(site.segmentation.opacity)
                .unwrap_or(APP_SEG_OPACITY),
            seg_outline: pick(
                user.segmentation.outline,
                site.segmentation.outline,
                APP_SEG_OUTLINE,
            ),
            smooth: pick(user.display.smooth, site.display.smooth, APP_SMOOTH),
            vrt_ct: static_preset(
                user.vrt.ct.as_deref().or(site.vrt.ct.as_deref()),
                Modality3d::Ct,
            ),
            vrt_mr: static_preset(
                user.vrt.mr.as_deref().or(site.vrt.mr.as_deref()),
                Modality3d::Mr,
            ),
            keymap,
            site_keymap,
        }
    }

    /// Opening window of a grey image of modality `modality` (its source series').
    pub fn window_for(&self, modality: Option<&str>) -> Option<VoiWindow> {
        let modality = normalize_modality(modality?)?;
        if !window_allowed(&modality) {
            return None;
        }
        self.windows.get(&modality).map(|w| w.window())
    }

    /// Preset a new 3D of `modality` opens with.
    pub fn vrt_preset(&self, modality: Modality3d) -> &'static str {
        match modality {
            Modality3d::Ct => self.vrt_ct,
            Modality3d::Mr => self.vrt_mr,
        }
    }
}

/// `localStorage` key of a user's record.
pub fn storage_key(user: Option<&str>) -> String {
    format!("oxideviewer.preferences|{}", user.unwrap_or("anonyme"))
}

/// What a reading dropped, one item each: `windows.PT : modalité sans fenêtre`, in the
/// current language.
pub fn rejected_list(rejected: &[Rejected]) -> String {
    rejected
        .iter()
        .map(|r| {
            crate::i18n::trf(
                "{field} : {reason}",
                &[
                    ("field", r.field.clone()),
                    ("reason", crate::i18n::tr(r.reason).to_owned()),
                ],
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The effective preferences of this session, for code that is no component (the key
/// handler, `SegmentationState::named`, `VrtState::new`): the application's until a
/// `UserPreferences` opens, then kept in step with it.
pub fn current() -> Resolved {
    CURRENT.with(|c| c.borrow().clone())
}

/// [`current`] without a copy.
pub fn with_current<R>(f: impl FnOnce(&Resolved) -> R) -> R {
    CURRENT.with(|c| f(&c.borrow()))
}

/// The keys in force, tracked: tooltips and the shortcuts' list follow a new key at once.
pub fn with_keymap<R>(f: impl FnOnce(&Keymap) -> R) -> R {
    KEYMAP_VERSION.with(|v| v.track());
    with_current(|r| f(&r.keymap))
}

thread_local! {
    static CURRENT: std::cell::RefCell<Resolved> = std::cell::RefCell::new(Resolved::default());
    /// Bumped when the keys in force change (`with_keymap`). Reference-counted, as
    /// `i18n`'s language: an arena signal would die with the component that first read it.
    static KEYMAP_VERSION: ArcRwSignal<u64> = ArcRwSignal::new(0);
}

/// The preferences of the session (context, `Copy`): the site's, the signed-in user's
/// (read from this browser once known: `open_for`) and what they make.
#[derive(Clone, Copy)]
pub struct UserPreferences {
    /// `None` until someone is known; `Some(None)`: anonymous.
    user: RwSignal<Option<Option<String>>>,
    site: RwSignal<Preferences>,
    mine: RwSignal<Preferences>,
    pub resolved: Memo<Resolved>,
    /// A write to this browser failed (storage full or refused): said in the dialog.
    pub save_failed: RwSignal<bool>,
    /// Who writes, in the page's `oxideviewer-preferences` events: the app and the
    /// preferences' module (`preferences_ui`) each read again what the other wrote.
    writer: StoredValue<String>,
}

impl Default for UserPreferences {
    fn default() -> UserPreferences {
        UserPreferences::new()
    }
}

impl UserPreferences {
    pub fn new() -> UserPreferences {
        let user = RwSignal::new(None);
        let site = RwSignal::new(Preferences::default());
        let mine = RwSignal::new(Preferences::default());
        let resolved =
            Memo::new(move |_| site.with(|s| mine.with(|m| Resolved::from_layers(s, m))));
        let prefs = UserPreferences {
            user,
            site,
            mine,
            resolved,
            save_failed: RwSignal::new(false),
            writer: StoredValue::new(browser::writer_id()),
        };
        browser::listen(prefs);
        prefs
    }

    /// The site's defaults (`preferences` of `config.json`).
    pub fn set_site(&self, site: Preferences) {
        self.site.set(site);
        self.refresh();
    }

    /// Reads the record of `user` (`CurrentUser::id`, `None`: anonymous) in this browser.
    pub fn open_for(&self, user: Option<&str>) {
        let user = user.map(str::to_owned);
        if self.user.get_untracked().as_ref() == Some(&user) {
            return;
        }
        let stored = browser::load(&storage_key(user.as_deref())).unwrap_or_default();
        self.user.set(Some(user));
        self.mine.set(stored);
        self.refresh();
    }

    /// The user whose record is open (`Some(None)`: anonymous), untracked.
    pub fn user(&self) -> Option<Option<String>> {
        self.user.get_untracked()
    }

    /// Whether someone is known (tracked).
    pub fn is_open(&self) -> bool {
        self.user.with(Option::is_some)
    }

    /// The `localStorage` key of the open record.
    fn key(&self) -> Option<String> {
        self.user
            .get_untracked()
            .map(|user| storage_key(user.as_deref()))
    }

    /// Reads the user's choices (tracked).
    pub fn with_mine<R>(&self, f: impl FnOnce(&Preferences) -> R) -> R {
        self.mine.with(f)
    }

    /// Reads the site's defaults (tracked).
    pub fn with_site<R>(&self, f: impl FnOnce(&Preferences) -> R) -> R {
        self.site.with(f)
    }

    /// The user's choices (untracked), for the export.
    pub fn mine(&self) -> Preferences {
        self.mine.get_untracked()
    }

    /// The site's defaults (untracked).
    pub fn site(&self) -> Preferences {
        self.site.get_untracked()
    }

    /// Changes the user's choices and writes them at once, over the record as it is now in
    /// this browser (another tab may have written since). Nothing until someone is known.
    pub fn update(&self, f: impl FnOnce(&mut Preferences)) {
        let Some(key) = self.key() else {
            return;
        };
        let mut prefs = browser::load(&key).unwrap_or_else(|| self.mine.get_untracked());
        f(&mut prefs);
        self.save(&key, prefs);
    }

    /// The user's choices replaced (an import).
    pub fn replace(&self, prefs: Preferences) {
        if let Some(key) = self.key() {
            self.save(&key, prefs);
        }
    }

    /// The user's record erased: the site's and the application's values again.
    pub fn reset(&self) {
        self.replace(Preferences::default());
    }

    fn save(&self, key: &str, prefs: Preferences) {
        let text = (!prefs.is_empty()).then(|| prefs.to_json());
        if browser::store(key, text.as_deref()) {
            browser::announce(&self.writer.get_value());
        } else {
            self.save_failed.set(true);
        }
        self.mine.set(prefs);
        self.refresh();
    }

    /// Another tab, or the other module of this page, wrote `key`: read it again, without
    /// writing.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    fn reload(&self, key: &str) {
        let Some(open) = self.user.try_with_untracked(Clone::clone) else {
            return;
        };
        if open.map(|user| storage_key(user.as_deref())).as_deref() == Some(key) {
            self.mine.set(browser::load(key).unwrap_or_default());
            self.refresh();
        }
    }

    fn refresh(&self) {
        let resolved = self.resolved.get_untracked();
        let keys_changed = CURRENT.with(|c| {
            let mut c = c.borrow_mut();
            let changed = c.keymap != resolved.keymap;
            *c = resolved;
            changed
        });
        if keys_changed {
            KEYMAP_VERSION.with(|v| v.update(|n| *n += 1));
        }
    }
}

/// This browser's `localStorage`.
mod browser {
    use super::{Preferences, UserPreferences};

    /// The record under `key`: `Some(default)` when absent or unreadable as preferences
    /// (what is invalid in it dropped), `None` when the storage itself fails.
    #[cfg(target_arch = "wasm32")]
    pub fn load(key: &str) -> Option<Preferences> {
        let storage = leptos::prelude::window().local_storage().ok().flatten()?;
        let text = storage.get_item(key).ok()?;
        Some(
            text.and_then(|t| Preferences::from_json(&t).ok())
                .map(|(prefs, _)| prefs)
                .unwrap_or_default(),
        )
    }

    /// Writes (`Some`) or removes (`None`) the record; whether it worked.
    #[cfg(target_arch = "wasm32")]
    pub fn store(key: &str, text: Option<&str>) -> bool {
        let Some(storage) = leptos::prelude::window().local_storage().ok().flatten() else {
            return false;
        };
        match text {
            Some(t) => storage.set_item(key, t).is_ok(),
            None => storage.remove_item(key).is_ok(),
        }
    }

    /// Name of the page's event saying the preferences were written.
    #[cfg(target_arch = "wasm32")]
    const EVENT: &str = "oxideviewer-preferences";

    /// A writer's id, random: the app's module and the preferences' module each have theirs.
    #[cfg(target_arch = "wasm32")]
    pub fn writer_id() -> String {
        js_sys::Math::random().to_string()
    }

    /// Tells the other module of the page that `writer` wrote (the `storage` event reaches
    /// the other tabs only).
    #[cfg(target_arch = "wasm32")]
    pub fn announce(writer: &str) {
        let init = web_sys::CustomEventInit::new();
        init.set_detail(&writer.into());
        if let Ok(event) = web_sys::CustomEvent::new_with_event_init_dict(EVENT, &init) {
            let _ = leptos::prelude::window().dispatch_event(&event);
        }
    }

    /// Reads the record again when another tab, or the other module of this page, writes
    /// it; for as long as the owner of `prefs` lives.
    #[cfg(target_arch = "wasm32")]
    pub fn listen(prefs: UserPreferences) {
        use leptos::prelude::{WithUntracked, WithValue};
        use wasm_bindgen::JsCast;
        let reload_open = move || {
            if let Some(key) = prefs
                .user
                .try_with_untracked(Clone::clone)
                .flatten()
                .map(|u| super::storage_key(u.as_deref()))
            {
                prefs.reload(&key);
            }
        };
        let storage = leptos::prelude::window_event_listener(
            leptos::ev::storage,
            move |ev: web_sys::StorageEvent| match ev.key() {
                Some(key) => prefs.reload(&key),
                // `localStorage.clear()`.
                None => reload_open(),
            },
        );
        let page = leptos::prelude::window_event_listener_untyped(EVENT, move |ev| {
            let writer = ev
                .dyn_ref::<web_sys::CustomEvent>()
                .and_then(|e| e.detail().as_string());
            let mine = prefs.writer.try_with_value(Clone::clone);
            if writer.is_some() && writer != mine {
                reload_open();
            }
        });
        leptos::prelude::on_cleanup(move || {
            storage.remove();
            page.remove();
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn load(_key: &str) -> Option<Preferences> {
        Some(Preferences::default())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn store(_key: &str, _text: Option<&str>) -> bool {
        true
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn listen(_prefs: UserPreferences) {}

    #[cfg(not(target_arch = "wasm32"))]
    pub fn writer_id() -> String {
        String::new()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn announce(_writer: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::KeyAction;

    fn read(text: &str) -> (Preferences, Vec<Rejected>) {
        Preferences::from_json(text).expect(text)
    }

    fn full() -> Preferences {
        let mut p = Preferences::default();
        p.windows.insert(
            "CT".into(),
            Some(DefaultWindow {
                center: -600.0,
                width: 1500.0,
            }),
        );
        p.windows.insert("MR".into(), None);
        p.tool = Some("length".into());
        p.sync = SyncPrefs {
            slices: Some(true),
            window: Some(false),
            reference_lines: Some(true),
        };
        p.segmentation = SegPrefs {
            opacity: Some(0.25),
            outline: Some(false),
        };
        p.display = DisplayPrefs {
            smooth: Some(false),
        };
        p.vrt = VrtPrefs {
            ct: Some("lung".into()),
            mr: Some("mr_mip".into()),
        };
        p.keys.insert("invert".into(), vec!["j".into()]);
        p.keys.insert("key-image".into(), vec![]);
        p
    }

    #[test]
    fn empty_text_is_empty_preferences() {
        for text in ["{}", r#"{"version":1}"#] {
            let (p, rejected) = read(text);
            assert!(p.is_empty());
            assert!(rejected.is_empty());
        }
    }

    #[test]
    fn round_trip() {
        let p = full();
        let (back, rejected) = read(&p.to_json());
        assert_eq!(rejected, []);
        assert_eq!(back, p);
        assert_eq!(Preferences::default().to_json(), r#"{"version":1}"#);
        // The export reads back too, `exportedAt` ignored.
        let (back, rejected) = read(&p.export_json("2026-12-05T10:00:00Z"));
        assert_eq!(rejected, []);
        assert_eq!(back, p);
        assert_eq!(p.count(), 2 + 2 + 9);
    }

    #[test]
    fn future_version_is_refused_whole() {
        assert_eq!(
            Preferences::from_json(r#"{"version":2,"tool":"pan"}"#),
            Err(refusal::FUTURE_VERSION)
        );
        let huge = format!(r#"{{"version":1,"x":"{}"}}"#, "a".repeat(MAX_IMPORT_BYTES));
        assert_eq!(Preferences::from_json(&huge), Err(refusal::TOO_LARGE));
        for text in [
            "[]",
            r#""x""#,
            r#"{"version":1,"tool":"#,
            "",
            r#"{"version":"1"}"#,
            r#"{"version":0}"#,
        ] {
            assert_eq!(
                Preferences::from_json(text),
                Err(refusal::NOT_PREFERENCES),
                "{text}"
            );
        }
    }

    #[test]
    fn bad_fields_are_dropped_and_named() {
        let (p, rejected) = read(
            r#"{"version":1,
                "windows":{"CT":{"center":40,"width":0},"PT":{"center":2,"width":5},
                           "ct!":{"center":1,"width":1},"MR":{"center":300,"width":600},
                           "US":{"center":"a","width":1}},
                "tool":"brush",
                "segmentation":{"opacity":1.5,"outline":"yes"},
                "vrt":{"ct":"mr_soft","mr":"nothing"},
                "display":{"smooth":0},
                "sync":{"slices":"yes","window":true}}"#,
        );
        let fields: Vec<(&str, &str)> = rejected
            .iter()
            .map(|r| (r.field.as_str(), r.reason))
            .collect();
        for expected in [
            ("windows.CT", reason::BAD_WINDOW),
            ("windows.PT", reason::NO_WINDOW),
            ("windows.ct!", reason::BAD_MODALITY),
            ("windows.US", reason::BAD_WINDOW),
            ("tool", reason::TOOL_NOT_ALLOWED),
            ("segmentation.opacity", reason::BAD_OPACITY),
            ("segmentation.outline", reason::NOT_AN_OBJECT),
            ("vrt.ct", reason::OTHER_MODALITY_PRESET),
            ("vrt.mr", reason::UNKNOWN_PRESET),
            ("sync.slices", reason::NOT_AN_OBJECT),
            ("display.smooth", reason::NOT_AN_OBJECT),
        ] {
            assert!(fields.contains(&expected), "{expected:?} not in {fields:?}");
        }
        assert_eq!(rejected.len(), 11);
        // Beside them, what is valid is kept.
        assert_eq!(
            p.windows.get("MR"),
            Some(&Some(DefaultWindow {
                center: 300.0,
                width: 600.0
            }))
        );
        assert_eq!(p.windows.len(), 1);
        assert_eq!(p.sync.window, Some(true));
        assert_eq!(p.sync.slices, None);
        assert_eq!(p.tool, None);
        assert_eq!(p.segmentation, SegPrefs::default());
        assert_eq!(p.vrt, VrtPrefs::default());

        for (tool, why) in [
            (r#""crosshair""#, reason::TOOL_NOT_ALLOWED),
            ("3", reason::NOT_AN_OBJECT),
            (r#""lasso""#, reason::UNKNOWN_TOOL),
        ] {
            let (p, rejected) = read(&format!(r#"{{"tool":{tool}}}"#));
            assert_eq!(p.tool, None);
            assert_eq!(rejected, [Rejected::new("tool", why)]);
        }
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let (p, rejected) = read(r#"{"version":1,"theme":"dark","__proto__":{}}"#);
        assert!(p.is_empty());
        assert!(rejected.is_empty());
    }

    #[test]
    fn hostile_texts_never_panic() {
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        let mut wide = String::from(r#"{"keys":{"#);
        for i in 0..2000 {
            wide.push_str(&format!(r#""a{i}":["x","y","z"],"#));
        }
        wide.push_str(r#""reset":["Escape"]}}"#);
        for text in [
            deep.as_str(),
            wide.as_str(),
            r#"{"windows":[1,2],"sync":3,"segmentation":"x","vrt":[],"keys":"r"}"#,
            r#"{"keys":{"reset":[1,2]},"windows":{"CT":null}}"#,
            r#"{"windows":{"CT":{"center":1e400,"width":1}}}"#,
        ] {
            if let Ok((p, _)) = Preferences::from_json(text) {
                // Nothing invalid applied.
                let r = Resolved::from_layers(&Preferences::default(), &p);
                assert_eq!(
                    r.keymap.action(keymap::KeyContext::Image, "r"),
                    Some(KeyAction::Reset)
                );
                assert!(r.windows.is_empty());
            }
        }
    }

    #[test]
    fn modality_keys_are_normalised() {
        let (p, rejected) = read(r#"{"windows":{" ct ":{"center":40,"width":400}}}"#);
        assert_eq!(rejected, []);
        assert!(p.windows.contains_key("CT"));
        assert_eq!(normalize_modality("RTDOSE"), Some("RTDOSE".into()));
        assert_eq!(normalize_modality("C"), None);
        assert_eq!(normalize_modality("ABCDEFGHI"), None);
    }

    #[test]
    fn layers_user_over_site_over_app() {
        let (site, _) = read(
            r#"{"tool":"zoom","sync":{"slices":true},"windows":{"CT":{"center":40,"width":400}},"vrt":{"ct":"soft"}}"#,
        );
        let (user, _) = read(r#"{"tool":"length","windows":{"CT":null},"vrt":{"mr":"mr_mip"}}"#);
        let r = Resolved::from_layers(&site, &user);
        assert_eq!(r.tool, Tool::Length);
        assert!(r.sync_slices);
        assert!(!r.sync_voi);
        assert!(r.reference_lines);
        // The user chose the file's window against the site's.
        assert_eq!(r.window_for(Some("CT")), None);
        assert_eq!(r.vrt_ct, "soft");
        assert_eq!(r.vrt_mr, "mr_mip");

        let app = Resolved::from_layers(&Preferences::default(), &Preferences::default());
        assert_eq!(app.tool, Tool::WindowLevel);
        assert_eq!(
            (app.sync_slices, app.sync_voi, app.reference_lines),
            (false, false, true)
        );
        assert_eq!((app.seg_opacity, app.seg_outline), (0.5, true));
        assert!(app.smooth);
        // « Pixels nets » chosen by the user wins over the site's smoothing.
        let (site, _) = read(r#"{"display":{"smooth":true}}"#);
        let (user, _) = read(r#"{"display":{"smooth":false}}"#);
        assert!(!Resolved::from_layers(&site, &user).smooth);
        assert!(!Resolved::from_layers(&user, &Preferences::default()).smooth);
        assert_eq!((app.vrt_ct, app.vrt_mr), ("bone", "mr_soft"));
        assert_eq!(app.keymap, Keymap::default());
        assert_eq!(app, Resolved::default());
    }

    #[test]
    fn user_keys_deviate_from_the_site_keys() {
        let (site, _) = read(r#"{"keys":{"invert":["j"]}}"#);
        let (user, _) = read(r#"{"keys":{"invert":["u"]}}"#);
        let r = Resolved::from_layers(&site, &user);
        assert_eq!(
            r.site_keymap.action(keymap::KeyContext::Image, "j"),
            Some(KeyAction::Invert)
        );
        assert_eq!(
            r.keymap.action(keymap::KeyContext::Image, "u"),
            Some(KeyAction::Invert)
        );
        assert_eq!(r.keymap.action(keymap::KeyContext::Image, "j"), None);
        assert_eq!(r.keymap.diff(&r.site_keymap), user.keys);
    }

    #[test]
    fn window_for_follows_modality() {
        let (user, _) = read(r#"{"windows":{"CT":{"center":-600,"width":1500}}}"#);
        let r = Resolved::from_layers(&Preferences::default(), &user);
        assert_eq!(
            r.window_for(Some("CT")),
            Some(VoiWindow {
                center: -600.0,
                width: 1500.0,
                function: VoiFunction::Linear
            })
        );
        assert_eq!(r.window_for(Some(" ct")), r.window_for(Some("CT")));
        assert_eq!(r.window_for(Some("MR")), None);
        assert_eq!(r.window_for(None), None);
    }

    #[test]
    fn storage_key_by_user() {
        assert_eq!(
            storage_key(Some("iss#sub")),
            "oxideviewer.preferences|iss#sub"
        );
        assert_eq!(storage_key(None), "oxideviewer.preferences|anonyme");
    }

    #[test]
    fn the_keys_in_force_follow_every_change() {
        use crate::keymap::KeyAction;
        let prefs = UserPreferences::new();
        prefs.open_for(None);
        let version = || KEYMAP_VERSION.with(|v| v.get_untracked());
        let invert = || with_keymap(|k| k.keys(KeyAction::Invert).to_vec());
        let before = version();
        prefs.update(|p| {
            p.keys.insert("invert".into(), vec!["j".into()]);
        });
        assert_eq!(invert(), ["j"]);
        assert!(version() > before);
        let between = version();
        prefs.update(|p| p.keys.clear());
        assert_eq!(invert(), ["i"]);
        assert!(version() > between);
    }

    #[test]
    fn reasons_and_refusals_are_translated() {
        for text in reason::ALL.iter().chain(refusal::ALL.iter()) {
            assert!(crate::i18n::has_english(text), "{text} not in EN");
        }
    }
}
