//! Interface language: English (default), French (source strings), German or Italian.
//!
//! Texts are written in French in the code and looked up in the English,
//! German or Italian table (gettext style): `tr("Mesures")`. Templates use `{name}`
//! placeholders: `trf("{n} mesure(s)", &[("n", n.to_string())])`. Reading
//! the language inside a reactive closure tracks it, so views switch
//! language without reloading.

use std::collections::HashMap;

use leptos::prelude::*;

mod it;
use it::IT;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    Fr,
    #[default]
    En,
    De,
    It,
}

impl Lang {
    /// The languages of the selector, in its order.
    pub const ALL: [Lang; 4] = [Lang::En, Lang::Fr, Lang::De, Lang::It];

    pub fn code(self) -> &'static str {
        match self {
            Lang::Fr => "fr",
            Lang::En => "en",
            Lang::De => "de",
            Lang::It => "it",
        }
    }

    /// Short label of the language selector.
    pub fn label(self) -> &'static str {
        match self {
            Lang::Fr => "FR",
            Lang::En => "EN",
            Lang::De => "DE",
            Lang::It => "IT",
        }
    }

    /// Name of the language in itself, for the settings dialog.
    pub fn name(self) -> &'static str {
        match self {
            Lang::Fr => "Français",
            Lang::En => "English",
            Lang::De => "Deutsch",
            Lang::It => "Italiano",
        }
    }

    pub fn parse(code: &str) -> Option<Lang> {
        match code.trim().to_ascii_lowercase().get(..2)? {
            "fr" => Some(Lang::Fr),
            "en" => Some(Lang::En),
            "de" => Some(Lang::De),
            "it" => Some(Lang::It),
            _ => None,
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const STORAGE_KEY: &str = "oxideviewer.lang";

thread_local! {
    static LANG: ArcRwSignal<Lang> = ArcRwSignal::new(initial());
    static ENGLISH: HashMap<&'static str, &'static str> = EN.iter().copied().collect();
    static GERMAN: HashMap<&'static str, &'static str> = DE.iter().copied().collect();
    static ITALIAN: HashMap<&'static str, &'static str> = IT.iter().copied().collect();
}

/// `?lang=` in the address, else the stored choice, else (under a native host) the device's
/// language, else English.
fn initial() -> Lang {
    #[cfg(target_arch = "wasm32")]
    {
        let window = leptos::prelude::window();
        let from_url = window
            .location()
            .search()
            .ok()
            .and_then(|s| s.split("lang=").nth(1).and_then(Lang::parse));
        let stored = window
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(STORAGE_KEY).ok().flatten())
            .and_then(|v| Lang::parse(&v));
        if let Some(lang) = from_url.or(stored) {
            return lang;
        }
        // Under the iPad app, the first language of the device the viewer knows.
        if let Some(lang) = crate::host::browser::current()
            .and_then(|host| crate::host::preferred_lang(&host.languages))
        {
            return lang;
        }
    }
    Lang::default()
}

/// Current language (tracked).
pub fn lang() -> Lang {
    LANG.with(|l| l.get())
}

/// Switches the interface language and remembers it in this browser.
pub fn set_lang(lang: Lang) {
    LANG.with(|l| l.set(lang));
    #[cfg(target_arch = "wasm32")]
    {
        let window = leptos::prelude::window();
        if let Some(storage) = window.local_storage().ok().flatten() {
            let _ = storage.set_item(STORAGE_KEY, lang.code());
        }
        if let Some(html) = window.document().and_then(|d| d.document_element()) {
            let _ = html.set_attribute("lang", lang.code());
        }
    }
}

/// `text` (French) in the current language.
pub fn tr(text: &'static str) -> &'static str {
    translate(lang(), text)
}

/// `text` in `lang`; texts missing from the tables stay in French (German
/// and Italian fall back on English first).
pub fn translate(lang: Lang, text: &'static str) -> &'static str {
    let english = || ENGLISH.with(|t| t.get(text).copied().unwrap_or(text));
    match lang {
        Lang::Fr => text,
        Lang::En => english(),
        Lang::De => GERMAN
            .with(|t| t.get(text).copied())
            .unwrap_or_else(english),
        Lang::It => ITALIAN
            .with(|t| t.get(text).copied())
            .unwrap_or_else(english),
    }
}

/// A number written with a decimal point (`1.5`) as `lang` writes it: a
/// decimal comma in French, German and Italian (`1,5`), the point in English.
pub fn decimal_in(text: &str, lang: Lang) -> String {
    match lang {
        Lang::En => text.to_owned(),
        Lang::Fr | Lang::De | Lang::It => text.replace('.', ","),
    }
}

/// [`decimal_in`] the current language (tracked).
pub fn decimal(text: &str) -> String {
    decimal_in(text, lang())
}

/// Whether the English table has `text` (tests of texts translated through a variable).
#[cfg(test)]
pub(crate) fn has_english(text: &str) -> bool {
    EN.iter().any(|(fr, _)| *fr == text)
}

/// Template `text` in the current language, `{name}` replaced by values.
pub fn trf(text: &'static str, args: &[(&str, String)]) -> String {
    fill(tr(text), args)
}

fn fill(template: &str, args: &[(&str, String)]) -> String {
    args.iter().fold(template.to_owned(), |out, (name, value)| {
        out.replace(&format!("{{{name}}}"), value)
    })
}

/// An overlay line of `oxideviewer_core::overlay`, whose labels are French.
pub fn overlay_line(line: &str) -> String {
    overlay_line_in(lang(), line)
}

/// `overlay_line` in `lang`.
fn overlay_line_in(lang: Lang, line: &str) -> String {
    for label in ["Coupe ", "Ép. ", "Oblique "] {
        if let Some(rest) = line.strip_prefix(label) {
            return format!("{}{rest}", translate(lang, label));
        }
    }
    // A slab: its mode, and the frames still missing (`overlay::slab_text`).
    for label in ["MIP ", "MinIP ", "Moy. "] {
        if let Some(rest) = line.strip_prefix(label) {
            return format!(
                "{}{}",
                translate(lang, label),
                rest.replace(" coupes)", translate(lang, " coupes)"))
            );
        }
    }
    // Notes of a slab (BF-04), whole lines.
    for note in ["Épaisseur en calcul", "Dose : plan central", "Aperçu"] {
        if line == note {
            return translate(lang, note).to_owned();
        }
    }
    // Brightness and contrast of a colour image.
    if let Some(rest) = line.strip_prefix("Lum. ") {
        return format!(
            "{}{}",
            translate(lang, "Lum. "),
            rest.replace(" · Contr. ", translate(lang, " · Contr. "))
        );
    }
    line.to_owned()
}

/// Words of the measurement labels in `lang`.
pub fn measure_words_in(lang: Lang) -> oxideviewer_core::annotation::MeasureWords {
    oxideviewer_core::annotation::MeasureWords {
        area: "A",
        mean: translate(lang, "moy"),
        min: "min",
        max: "max",
        cobb: "Cobb",
        segment: translate(lang, "segment"),
        segments: translate(lang, "segments"),
        central_plane: translate(lang, "plan central"),
    }
}

/// Words of the measurement labels in the current language (tracked).
pub fn measure_words() -> oxideviewer_core::annotation::MeasureWords {
    measure_words_in(lang())
}

/// French → English.
const EN: &[(&str, &str)] = &[
    // Application, sign-in
    ("Chargement de la configuration…", "Loading configuration…"),
    ("Page introuvable", "Page not found"),
    ("Connecté", "Signed in"),
    ("Déconnexion", "Sign out"),
    ("Connexion…", "Signing in…"),
    ("Connexion impossible : ", "Cannot sign in: "),
    ("Réessayer", "Try again"),
    ("Connexion annulée.", "Sign-in cancelled."),
    (
        "iPadOS a fermé l'affichage faute de mémoire : la page a été rechargée et le travail non enregistré est perdu.",
        "iPadOS closed the display for lack of memory: the page was reloaded and unsaved work is lost.",
    ),
    ("Changer…", "Change…"),
    ("Serveur", "Server"),
    ("Application iPad", "iPad app"),
    ("Aucune source de données", "No data source"),
    ("Ouverture de la collection…", "Opening the collection…"),
    ("Collection", "Collection"),
    ("Retour au portail", "Back to the portal"),
    (
        "Accès expiré. Relancez la visionneuse depuis le portail.",
        "Access expired. Launch the viewer again from the portal.",
    ),
    ("Accès refusé ou expiré", "Access denied or expired"),
    (
        "Le lien d'ouverture n'est plus valide. Relancez la visionneuse depuis le portail.",
        "The launch link is no longer valid. Launch the viewer again from the portal.",
    ),
    (
        "Impossible d'ouvrir la collection",
        "Cannot open the collection",
    ),
    (
        "Redirection vers le fournisseur d'identité…",
        "Redirecting to the identity provider…",
    ),
    ("Session expirée. ", "Session expired. "),
    ("Se reconnecter", "Sign in again"),
    ("Langue", "Language"),
    ("Paramètres", "Settings"),
    (
        "Aller à l'image de ce faisceau",
        "Go to the image of this beam",
    ),
    ("Faisceau sans isocentre", "Beam without isocentre"),
    ("Série RTPLAN vide", "Empty RTPLAN series"),
    (
        "L'isocentre est hors de la série affichée.",
        "The isocentre is outside the series shown.",
    ),
    ("Plan", "Plan"),
    ("RTPLAN indisponible : {e}", "RTPLAN unavailable: {e}"),
    ("RTPLAN illisible : {e}", "Unreadable RTPLAN: {e}"),
    (
        "Instances du RTPLAN indisponibles : {e}",
        "RTPLAN instances unavailable: {e}",
    ),
    (
        "Plan lu : « {name} », {n} faisceau(x).",
        "Plan read: “{name}”, {n} beam(s).",
    ),
    (
        "Aucune série d'images dans le repère du plan.",
        "No image series in the plan's frame of reference.",
    ),
    ("horaire", "clockwise"),
    ("antihoraire", "counter-clockwise"),
    ("Rayonnement inconnu", "Unknown radiation"),
    ("approuvé", "approved"),
    ("non approuvé", "not approved"),
    ("rejeté", "rejected"),
    ("Plan RT", "RT Plan"),
    ("Lire", "Read"),
    ("non chargé", "not loaded"),
    ("mise en place", "setup"),
    ("Aller à l'isocentre", "Go to the isocentre"),
    ("Retirer de l'affichage", "Remove from the display"),
    ("Isocentres", "Isocentres"),
    ("Doses du plan", "Doses of the plan"),
    ("Superposer", "Overlay"),
    ("Prescription", "Prescription"),
    ("Intention", "Intent"),
    ("Géométrie", "Geometry"),
    ("Relu par", "Reviewed by"),
    ("bras {a}", "gantry {a}"),
    ("coll. {a}", "coll. {a}"),
    ("table {a}", "couch {a}"),
    ("{d}/fraction", "{d}/fraction"),
    ("DSA {d} mm", "SAD {d} mm"),
    ("DSP {d} mm", "SSD {d} mm"),
    ("{n} points de contrôle", "{n} control points"),
    (
        "Curiethérapie : {n} application(s), non détaillée(s).",
        "Brachytherapy: {n} application(s), not detailed.",
    ),
    ("Faisceaux ({n})", "Beams ({n})"),
    ("prescrit {d}", "prescribed {d}"),
    ("min. {d}", "min. {d}"),
    ("max. {d}", "max. {d}"),
    ("Groupe {n}", "Group {n}"),
    (
        "{f} fractions, {b} faisceau(x)",
        "{f} fractions, {b} beam(s)",
    ),
    ("Masquer les isocentres", "Hide the isocentres"),
    ("Afficher les isocentres", "Show the isocentres"),
    ("arc", "arc"),
    ("statique", "static"),
    (
        "{d} en {n} fractions ({f}/fraction)",
        "{d} in {n} fractions ({f}/fraction)",
    ),
    ("filtre(s) en coin", "wedge(s)"),
    ("compensateur(s)", "compensator(s)"),
    ("bolus", "bolus"),
    ("cache(s)", "block(s)"),
    (
        "Vue du faisceau : le plan n'est plus chargé.",
        "Beam's eye view: the plan is no longer loaded.",
    ),
    (
        "Vue du faisceau : le plan est masqué.",
        "Beam's eye view: the plan is hidden.",
    ),
    (
        "Vue du faisceau : le plan n'est pas dans le repère de la CT.",
        "Beam's eye view: the plan is not in the CT's frame of reference.",
    ),
    (
        "Vue du faisceau : le plan n'est pas dans le repère de l'IRM.",
        "Beam's eye view: the plan is not in the MR's frame of reference.",
    ),
    (
        "Vue du faisceau : faisceau introuvable dans le plan.",
        "Beam's eye view: beam not found in the plan.",
    ),
    (
        "Vue du faisceau : le faisceau est masqué.",
        "Beam's eye view: the beam is hidden.",
    ),
    (
        "Vue du faisceau impossible : {why}.",
        "Beam's eye view unavailable: {why}.",
    ),
    ("Vue du faisceau", "Beam's eye view"),
    (
        "Vue du faisceau · {beam} · {plan}",
        "Beam's eye view · {beam} · {plan}",
    ),
    ("DSA {d} mm (supposée)", "SAD {d} mm (assumed)"),
    (
        "← → points de contrôle · ↑ ↓ faisceaux · Échap pour quitter",
        "← → control points · ↑ ↓ beams · Esc to leave",
    ),
    ("Quitter", "Leave"),
    ("Quitter la vue du faisceau", "Leave the beam's eye view"),
    ("Point de contrôle", "Control point"),
    (
        "Agit sur la 3D et la vue du faisceau",
        "Acts on the 3D and the beam's eye view",
    ),
    (
        "Vue du faisceau : aucune CT dans le repère du plan.",
        "Beam's eye view: no CT in the plan's frame of reference.",
    ),
    ("Masquer ce faisceau", "Hide this beam"),
    ("Afficher ce faisceau", "Show this beam"),
    ("Charger", "Load"),
    (
        "Charger les structures référencées par le plan",
        "Load the structures the plan references",
    ),
    (
        "Aucune CT de l'étude dans le repère du plan : ni faisceau en 3D, ni vue du faisceau.",
        "No CT of the study in the plan's frame of reference: no beam in 3D, no beam's eye view.",
    ),
    (
        "Vue du faisceau : aucun faisceau d'un plan montré dans le repère de la CT.",
        "Beam's eye view: no beam of a shown plan in the CT's frame of reference.",
    ),
    (
        "Vue du faisceau : aucun faisceau d'un plan montré dans le repère de l'IRM.",
        "Beam's eye view: no beam of a shown plan in the MR's frame of reference.",
    ),
    ("Tangage du plateau", "Table top pitch"),
    ("Roulis du plateau", "Table top roll"),
    ("Tangage du bras", "Gantry pitch"),
    ("Angle du collimateur", "Collimator angle"),
    ("Angle de la table", "Couch angle"),
    ("Angle excentrique du plateau", "Table top eccentric angle"),
    ("DSA virtuelles absentes", "Virtual SADs missing"),
    (
        "DSA virtuelles absentes : pas de vue du faisceau",
        "Virtual SADs missing: no beam's eye view",
    ),
    (
        "DSA virtuelles {x} / {y} mm : source à leur moyenne",
        "Virtual SADs {x} / {y} mm: source at their mean",
    ),
    ("DSA virtuelles {x} / {y} mm", "Virtual SADs {x} / {y} mm"),
    ("DSA virtuelle {d} mm", "Virtual SAD {d} mm"),
    ("DSA moyenne {d} mm", "Mean SAD {d} mm"),
    ("couche {k} / {n}", "layer {k} / {n}"),
    (
        "{n} spots, densité sur une grille de {c} mm",
        "{n} spots, density on a {c} mm grid",
    ),
    (
        ", {n} hors de la grille (illisibles ou à plus de {d} mm de l'axe)",
        ", {n} off the grid (unreadable or more than {d} mm from the axis)",
    ),
    (
        "← → couches · ↑ ↓ faisceaux · Échap pour quitter",
        "← → layers · ↑ ↓ beams · Esc to leave",
    ),
    ("1 spot", "1 spot"),
    ("{n} spots", "{n} spots"),
    (
        "Couches hors des paires de points de contrôle : lues point par point",
        "Layers outside the pairs of control points: read point by point",
    ),
    (
        "Spots illisibles au point de contrôle {k} : couche sans spots",
        "Unreadable spots at control point {k}: layer without spots",
    ),
    (
        "Spots au-delà du budget de lecture : couches lues sans leurs spots",
        "Spots beyond the reading budget: layers read without their spots",
    ),
    (
        "Balayage {mode} : pas de spots à dessiner",
        "Scan mode {mode}: no spots to draw",
    ),
    ("charge {q}", "charge {q}"),
    ("absent", "missing"),
    ("{v} (sans unité)", "{v} (no unit)"),
    ("{v} (unité {u} inconnue)", "{v} (unknown unit {u})"),
    ("1 couche", "1 layer"),
    ("{n} couches", "{n} layers"),
    ("mètres-set {m}", "meterset {m}"),
    ("balayage {mode}", "scan {mode}"),
    ("snout {id}", "snout {id}"),
    ("snouts {id}", "snouts {id}"),
    ("range shifter {id}", "range shifter {id}"),
    ("range shifters {id}", "range shifters {id}"),
    (
        "{n} dispositif(s) d'étalement latéral",
        "{n} lateral spreading device(s)",
    ),
    ("{n} modulateur(s) de parcours", "{n} range modulator(s)"),
    (
        "{n} bloc(s) d'ions, non dessiné(s)",
        "{n} ion block(s), not drawn",
    ),
    ("Couche d'énergie", "Energy layer"),
    ("Position du patient absente", "Patient position missing"),
    (
        "Position du patient inconnue ({p})",
        "Unknown patient position ({p})",
    ),
    ("Angle du bras absent", "Gantry angle missing"),
    ("Isocentre absent", "Isocentre missing"),
    (
        "{angle} illisible ou absent au point de contrôle {k}",
        "{angle} unreadable or missing at control point {k}",
    ),
    (
        "plateau : tangage {p}, roulis {r}",
        "table top: pitch {p}, roll {r}",
    ),
    ("Bras incliné (tangage {p})", "Tilted gantry (pitch {p})"),
    ("{why} : non dessiné en 3D", "{why}: not drawn in 3D"),
    ("{why} : non dessiné en 2D", "{why}: not drawn in 2D"),
    (
        "{why} : non dessiné en 2D ni en 3D",
        "{why}: not drawn in 2D nor in 3D",
    ),
    (
        "DSA absente : {d} mm supposés",
        "SAD missing: {d} mm assumed",
    ),
    ("{angle} absent : 0° supposé", "{angle} missing: 0° assumed"),
    ("Blocs lus, non dessinés", "Blocks read, not drawn"),
    (
        "Ouverture de l'applicateur dessinée à l'isocentre",
        "Applicator opening drawn at the isocentre",
    ),
    (
        "Divergence d'électrons approchée",
        "Approximate electron divergence",
    ),
    (
        "Applicateur circulaire dessiné en polygone de {n} côtés (aire à 0,2 % près)",
        "Circular applicator drawn as a polygon of {n} sides (area within 0.2 %)",
    ),
    (
        "Type de rayonnement absent : champ non dessiné",
        "Radiation type missing: field not drawn",
    ),
    ("applicateur", "applicator"),
    ("applicateur ∩ insert", "applicator ∩ insert"),
    ("protection", "shielding"),
    (
        "Faisceau autre qu'électrons : champ non dessiné",
        "Not an electron beam: field not drawn",
    ),
    (
        "Applicateur absent ou illisible : champ non dessiné",
        "Applicator missing or unreadable: field not drawn",
    ),
    (
        "Applicateur illisible : champ non dessiné",
        "Applicator unreadable: field not drawn",
    ),
    (
        "Bloc {n} illisible : champ non dessiné",
        "Block {n} unreadable: field not drawn",
    ),
    (
        "Bloc illisible : champ non dessiné",
        "Block unreadable: field not drawn",
    ),
    ("ouverture illisible", "opening unreadable"),
    ("Applicateur {id} ({size})", "Applicator {id} ({size})"),
    ("Applicateur ({size})", "Applicator ({size})"),
    ("insert", "insert"),
    (
        "Bloc {kind}, points illisibles",
        "Block {kind}, points unreadable",
    ),
    ("Bloc {kind}, {n} points", "Block {kind}, {n} points"),
    ("PC {k} / {n}", "CP {k} / {n}"),
    ("excentrique {a}", "eccentric {a}"),
    ("poids {w} ({mu} UM)", "weight {w} ({mu} MU)"),
    ("poids {w} ({m})", "weight {w} ({m})"),
    ("poids {w}", "weight {w}"),
    ("champ fermé", "field closed"),
    (
        "{kind} {open} / {pairs} paires ouvertes",
        "{kind} {open} / {pairs} pairs open",
    ),
    (
        "MLC {n} couches ({pairs} paires), {open} ouvertes",
        "MLC {n} layers ({pairs} pairs), {open} open",
    ),
    (
        "Dispositifs en séquence enrichie, non lus : champ non dessiné",
        "Devices in the enhanced sequence, not read: field not drawn",
    ),
    (
        "couche {n} : {pairs} paires à {d} mm de la source",
        "layer {n}: {pairs} pairs at {d} mm from the source",
    ),
    ("couche {n} : {pairs} paires", "layer {n}: {pairs} pairs"),
    (
        "classe privée Varian lue comme un RT Plan ({uid})",
        "Varian private class read as an RT Plan ({uid})",
    ),
    ("Classe", "Class"),
    (
        "Dispositif {t} non pris en charge : champ non dessiné",
        "Device {t} not supported: field not drawn",
    ),
    (
        "Aucun dispositif de limitation : champ non dessiné",
        "No beam limiting device: field not drawn",
    ),
    (
        "Champ non limité en {axis} : champ non dessiné",
        "Field not bounded in {axis}: field not drawn",
    ),
    (
        "Deux MLC déclarés : champ non dessiné",
        "Two MLCs declared: field not drawn",
    ),
    (
        "Positions {t} illisibles : champ non dessiné",
        "{t} positions unreadable: field not drawn",
    ),
    (
        "Faisceau autre que photons : champ non dessiné",
        "Not a photon beam: field not drawn",
    ),
    (
        "Plan RT : double-cliquer pour le lire dans l'onglet « Plan »",
        "RT Plan: double-click to read it in the “Plan” tab",
    ),
    (
        "Cliquer pour choisir ce faisceau dans l'onglet « Plan »",
        "Click to choose this beam in the “Plan” tab",
    ),
    (
        "Histogramme dose-volume du RTDOSE",
        "Dose-volume histogram of the RTDOSE",
    ),
    ("Dose par structure", "Dose per structure"),
    (
        "Histogramme dose-volume calculé",
        "Computed dose-volume histogram",
    ),
    (
        "Le RTSTRUCT n'est plus chargé.",
        "The RTSTRUCT is no longer loaded.",
    ),
    (
        "La dose n'est pas encore chargée.",
        "The dose is not loaded yet.",
    ),
    (
        "Aucune structure fermée à analyser dans ce RTSTRUCT.",
        "No closed structure to analyse in this RTSTRUCT.",
    ),
    ("Structure sans volume", "Structure without volume"),
    ("Analyse", "Analysis"),
    (
        "Histogrammes dose-volume enregistrés dans le RTDOSE",
        "Dose-volume histograms stored in the RTDOSE",
    ),
    ("HDV du fichier", "DVH of the file"),
    (
        "Ni la dose ni son plan ne référencent de RTSTRUCT.",
        "Neither the dose nor its plan references an RTSTRUCT.",
    ),
    (
        "Ouverture du plan référencé…",
        "Opening the referenced plan…",
    ),
    (
        "Ouverture des structures référencées…",
        "Opening the referenced structures…",
    ),
    (
        "Le RTPLAN référencé n'a pas pu être lu.",
        "The referenced RTPLAN could not be read.",
    ),
    (
        "RTPLAN référencé absent de l'étude.",
        "The referenced RTPLAN is not in the study.",
    ),
    (
        "RTSTRUCT référencé absent de l'étude.",
        "The referenced RTSTRUCT is not in the study.",
    ),
    (
        "Le RTSTRUCT référencé n'a pas pu être ouvert.",
        "The referenced RTSTRUCT could not be opened.",
    ),
    ("Structures", "Structures"),
    ("Calculer l'HDV", "Compute the DVH"),
    ("HDV {n}", "DVH {n}"),
    ("ROI {n}", "ROI {n}"),
    ("Volume (%)", "Volume (%)"),
    ("Structure", "Structure"),
    ("Volume (cm³)", "Volume (cm³)"),
    ("V (%)", "V (%)"),
    ("Dose ({u})", "Dose ({u})"),
    (
        "À {d} {u} : volume recevant au moins cette dose",
        "At {d} {u}: volume receiving at least this dose",
    ),
    (
        "Calcul : {name} ({k} / {n})",
        "Computing: {name} ({k} / {n})",
    ),
    (
        "{n} structure(s) analysée(s).",
        "{n} structure(s) analysed.",
    ),
    ("Masquer la courbe", "Hide the curve"),
    ("Afficher la courbe", "Show the curve"),
    ("HDV sans données", "DVH without data"),
    (
        "HDV de type non pris en charge",
        "DVH of an unsupported type",
    ),
    ("HDV incohérent", "Inconsistent DVH"),
    // DVH dose objectives
    ("Statistiques", "Statistics"),
    ("Objectifs", "Objectives"),
    ("Conforme", "Met"),
    ("Non conforme", "Not met"),
    ("Non évaluable", "Not evaluable"),
    (
        "Aucun objectif pour ces structures : en ajouter ci-dessous, ou dans config.json (doseObjectives).",
        "No objective for these structures: add some below, or in config.json (doseObjectives).",
    ),
    ("Objectif", "Objective"),
    ("Obtenu", "Achieved"),
    ("Marge", "Margin"),
    ("Résultat", "Result"),
    ("Retirer l'objectif", "Remove the objective"),
    ("Objectif de config.json", "Objective from config.json"),
    ("Ajouter", "Add"),
    (
        "Syntaxe : Dmax<45Gy, Dmean<20Gy, D95%>=57Gy, D2cc<50Gy, V20Gy<30%, V95%>=98% ; une dose en % est un pourcentage de la dose de référence.",
        "Syntax: Dmax<45Gy, Dmean<20Gy, D95%>=57Gy, D2cc<50Gy, V20Gy<30%, V95%>=98%; a dose in % is a percentage of the reference dose.",
    ),
    ("Objectif refusé : {e}.", "Objective refused: {e}."),
    (
        "Cet objectif est déjà listé pour cette structure.",
        "This objective is already listed for this structure.",
    ),
    ("règle {n}", "rule {n}"),
    (
        "doseObjectives : la règle {n} ne nomme aucune structure",
        "doseObjectives: rule {n} names no structure",
    ),
    (
        "doseObjectives : « {o} » ({s}) refusé, {e}",
        "doseObjectives: “{o}” ({s}) refused, {e}",
    ),
    ("Limite", "Limit"),
    ("HDV indisponible ({e})", "DVH unavailable ({e})"),
    (
        "Dose de référence des objectifs en % : {d} Gy ({s}).",
        "Reference dose of the objectives in %: {d} Gy ({s}).",
    ),
    (
        "Pas de dose de prescription : les objectifs en % de la dose ne sont pas évaluables (saisir une dose de référence dans l'onglet Dose).",
        "No prescribed dose: objectives in % of the dose cannot be evaluated (type a reference dose in the Dose tab).",
    ),
    ("Objectifs de dose", "Dose objectives"),
    ("objectif vide", "empty objective"),
    (
        "mesure inconnue (Dmax, Dmin, Dmean, D95%, D2cc, V20Gy, V95%)",
        "unknown metric (Dmax, Dmin, Dmean, D95%, D2cc, V20Gy, V95%)",
    ),
    ("nombre attendu", "number expected"),
    (
        "unité de volume attendue après D (%, cc)",
        "volume unit expected after D (%, cc)",
    ),
    (
        "unité de dose attendue après V (Gy, cGy, %)",
        "dose unit expected after V (Gy, cGy, %)",
    ),
    (
        "opérateur attendu (<, <=, >, >=)",
        "operator expected (<, <=, >, >=)",
    ),
    (
        "unité de dose attendue (Gy, cGy, %)",
        "dose unit expected (Gy, cGy, %)",
    ),
    (
        "unité de volume attendue (%, cc)",
        "volume unit expected (%, cc)",
    ),
    (
        "texte en trop après l'objectif",
        "extra text after the objective",
    ),
    ("valeur hors limites", "value out of range"),
    (
        "dose relative : objectif non évaluable",
        "relative dose: objective not evaluable",
    ),
    (
        "pas de dose de prescription : saisir une dose de référence",
        "no prescribed dose: type a reference dose",
    ),
    (
        "volume de la structure inconnu",
        "volume of the structure unknown",
    ),
    (
        "structure plus petite que le volume de l'objectif",
        "structure smaller than the objective's volume",
    ),
    ("Dmoy", "Dmean"),
    ("Version d'OxideViewer", "OxideViewer version"),
    ("inconnue", "unknown"),
    // About
    ("À propos", "About"),
    ("Licence", "License"),
    ("AGPL-3.0 ou commerciale", "AGPL-3.0 or commercial"),
    (
        "Logiciel libre sous AGPL-3.0 ; licence commerciale d'Alambec Inc. sur demande.",
        "Free software under the AGPL-3.0; a commercial license from Alambec Inc. on request.",
    ),
    ("Version", "Version"),
    ("Composants tiers", "Third-party components"),
    ("Licences et mentions", "Licenses and notices"),
    (
        "Visionneuse DICOM web, écrite en Rust et WebAssembly.",
        "Web DICOM viewer, written in Rust and WebAssembly.",
    ),
    (
        "Outil de recherche uniquement : OxideViewer n'est pas un dispositif médical.",
        "For research use only: OxideViewer is not a medical device.",
    ),
    ("Un logiciel d'Alambec Inc.", "Software by Alambec Inc."),
    ("Intéressé ? Écrivez-nous à", "Interested? Contact us at"),
    // Study list
    ("Liste d'études", "Study list"),
    ("{n} étude(s)", "{n} stud(y/ies)"),
    ("Patient", "Patient"),
    ("ID patient", "Patient ID"),
    ("Date", "Date"),
    ("Description", "Description"),
    ("Modalités", "Modalities"),
    ("Accession", "Accession"),
    ("Instances", "Instances"),
    ("Nom", "Name"),
    ("ID", "ID"),
    ("N° accession", "Accession #"),
    ("Recherche…", "Searching…"),
    (
        "Impossible d'interroger le PACS : ",
        "Cannot query the PACS: ",
    ),
    (
        "Aucune étude ne correspond aux filtres.",
        "No study matches the filters.",
    ),
    (
        "Afficher les séries de l'étude",
        "Show the series of the study",
    ),
    ("N°", "#"),
    ("Modalité", "Modality"),
    ("CT, MR…", "CT, MR…"),
    ("Aucune étude.", "No study."),
    ("Ouvrir", "Open"),
    ("Précédent", "Previous"),
    ("Suivant", "Next"),
    ("Page {n}", "Page {n}"),
    ("Recherche impossible : ", "Search failed: "),
    ("Séries indisponibles : ", "Series unavailable: "),
    ("Chargement des séries…", "Loading series…"),
    ("(sans description)", "(no description)"),
    // Viewer page
    ("Aucune étude demandée.", "No study requested."),
    ("Chargement de l'étude…", "Loading study…"),
    ("Étude indisponible : ", "Study unavailable: "),
    ("Aucune série affichable.", "No displayable series."),
    (
        "série absente des études ouvertes",
        "series of no open study",
    ),
    ("Glisser une série ici", "Drop a series here"),
    ("Segmentation", "Segmentation"),
    ("Mesures ({n})", "Measurements ({n})"),
    // Series panel
    ("Séries", "Series"),
    ("im.", "img."),
    (
        "Téléchargement de la segmentation…",
        "Downloading the segmentation…",
    ),
    (
        "Ouverture de la série segmentée…",
        "Opening the segmented series…",
    ),
    (
        "Téléchargement des frames de la segmentation…",
        "Downloading the frames of the segmentation…",
    ),
    ("Lecture de la segmentation…", "Reading the segmentation…"),
    ("Affichage de la segmentation…", "Showing the segmentation…"),
    ("Rétrécir les miniatures", "Shrink the thumbnails"),
    ("Agrandir les miniatures", "Enlarge the thumbnails"),
    (
        "Glisser vers un viewport ou double-cliquer",
        "Drag to a viewport or double-click",
    ),
    (
        "Segmentation : glisser vers un viewport ou double-cliquer pour l'ouvrir sur sa série",
        "Segmentation: drag to a viewport or double-click to open it on its series",
    ),
    (
        "Cliquer pour sélectionner cette segmentation",
        "Click to select this segmentation",
    ),
    (
        "Cliquer pour sélectionner ce segment",
        "Click to select this segment",
    ),
    (
        "Annotations : glisser vers un viewport ou double-cliquer pour charger leurs zones et leurs mesures",
        "Annotations: drag to a viewport or double-click to load their zones and measurements",
    ),
    (
        "Rapport structuré : glisser vers un viewport ou double-cliquer",
        "Structured report: drag to a viewport or double-click",
    ),
    ("Série non affichable", "Series cannot be displayed"),
    ("Non affichable", "Not displayable"),
    (
        "État de présentation : glisser vers un viewport ou double-cliquer",
        "Presentation state: drag onto a viewport or double-click",
    ),
    ("Métadonnées indisponibles", "Metadata unavailable"),
    ("Non pris en charge", "Not supported"),
    (
        "Table de fenêtrage approchée par une fenêtre linéaire",
        "Windowing table approximated by a linear window",
    ),
    (
        "Table de présentation approchée par sa forme",
        "Presentation table approximated by its shape",
    ),
    (
        "Table de modalité approchée par une pente et une ordonnée",
        "Modality table approximated by a slope and an intercept",
    ),
    (
        "{n} graphique(s) composé(s) non dessiné(s)",
        "{n} compound graphic(s) not drawn",
    ),
    (
        "{n} élément(s) en unités de matrice non dessiné(s)",
        "{n} item(s) in matrix units not drawn",
    ),
    (
        "Surimpressions de l'image : {groups}",
        "Image overlays: {groups}",
    ),
    (
        "Soustraction (masque) XA ignorée",
        "XA subtraction (mask) ignored",
    ),
    (
        "Profil colorimétrique ICC ignoré",
        "ICC colour profile ignored",
    ),
    (
        "Élément mal formé ignoré : {what}",
        "Malformed item ignored: {what}",
    ),
    (
        "Palette de couleurs non appliquée",
        "Colour palette not applied",
    ),
    (
        "Fenêtre appliquée telle quelle : Modality LUT incompatible",
        "Window applied as given: incompatible Modality LUT",
    ),
    (
        "Début de table ambigu (signé ou non) : lu comme non signé",
        "Ambiguous table start (signed or not): read as unsigned",
    ),
    (
        "Image non concernée par cet état de présentation",
        "Image not covered by this presentation state",
    ),
    ("Aucun", "None"),
    ("(sans libellé)", "(no label)"),
    ("{n} image(s)", "{n} image(s)"),
    ("Calques", "Layers"),
    ("Avis", "Notices"),
    (
        "Série référencée absente de l'étude",
        "Referenced series not in the study",
    ),
    (
        "État de présentation non pris en charge",
        "Presentation state not supported",
    ),
    (
        "Aucun état de présentation dans cette série",
        "No presentation state in this series",
    ),
    (
        "État de présentation illisible : {e}",
        "Unreadable presentation state: {e}",
    ),
    (
        "État de présentation introuvable",
        "Presentation state not found",
    ),
    (
        "Série d'images indisponible : {e}",
        "Image series unavailable: {e}",
    ),
    ("délai dépassé", "timed out"),
    (
        "Chargement : {n} / {total} images",
        "Loading: {n} / {total} images",
    ),
    ("1 repérage à part", "1 localizer set apart"),
    ("{n} repérages à part", "{n} localizers set apart"),
    (
        "Une image de repérage (LOCALIZER) est mise à part : la pile ne montre que les coupes de la série",
        "A localizer image (LOCALIZER) is set apart: the stack shows only the series' slices",
    ),
    (
        "{n} images de repérage (LOCALIZER) sont mises à part : la pile ne montre que les coupes de la série",
        "{n} localizer images (LOCALIZER) are set apart: the stack shows only the series' slices",
    ),
    ("Charger les mesures", "Load measurements"),
    (
        "Charger les mesures de ce rapport",
        "Load the measurements of this report",
    ),
    // Toolbar
    ("Outils", "Tools"),
    ("Fenêtrage (bouton gauche)", "Window/level (left button)"),
    ("Déplacer", "Pan"),
    ("Déplacement", "Pan"),
    ("Zoom", "Zoom"),
    ("Défiler", "Scroll"),
    ("Défilement de la pile", "Stack scroll"),
    ("Croix", "Crosshair"),
    ("Curseur croisé (MPR)", "Crosshair (MPR)"),
    ("Longueur", "Length"),
    ("Mesure de longueur", "Length measurement"),
    ("Angle", "Angle"),
    (
        "Mesure d'angle (glisser puis cliquer)",
        "Angle measurement (drag, then click)",
    ),
    ("Ellipse", "Ellipse"),
    ("ROI ellipse", "Elliptical ROI"),
    ("Rectangle", "Rectangle"),
    ("ROI rectangle", "Rectangular ROI"),
    ("Sonde", "Probe"),
    ("Valeur en un point", "Value at a point"),
    ("Flèche", "Arrow"),
    ("Flèche annotée", "Annotated arrow"),
    ("Angle de Cobb", "Cobb angle"),
    ("Polygone", "Polygon"),
    ("Main levée", "Freehand"),
    ("Polyligne", "Polyline"),
    ("moy", "mean"),
    ("segment", "segment"),
    ("segments", "segments"),
    (
        "SUVmax {max} · SUVmoy {mean}",
        "SUVmax {max} · SUVmean {mean}",
    ),
    (
        "Dmax {max} {u} · Dmoy {mean} {u}",
        "Dmax {max} {u} · Dmean {mean} {u}",
    ),
    (
        "id;type;libellé;série;coupe;valeur;unité;moyenne;écart-type;min;max;aire_mm2;suv_max;dose_max_gy",
        "id;type;label;series;slice;value;unit;mean;std;min;max;area_mm2;suv_max;dose_max_gy",
    ),
    ("oxideviewer-mesures.csv", "oxideviewer-measurements.csv"),
    (
        "Angle de Cobb (deux glissers, un par segment)",
        "Cobb angle (two drags, one per segment)",
    ),
    (
        "Longueur multi-segments (un clic par sommet, double-clic ou Entrée pour finir)",
        "Multi-segment length (one click per vertex, double-click or Enter to finish)",
    ),
    (
        "ROI polygonale (un clic par sommet, double-clic, Entrée ou clic sur le premier sommet pour fermer)",
        "Polygonal ROI (one click per vertex; double-click, Enter or a click on the first vertex to close)",
    ),
    (
        "ROI à main levée (glisser autour de la région)",
        "Freehand ROI (drag around the region)",
    ),
    ("Inverser", "Invert"),
    ("Pixels nets", "Sharp pixels"),
    (
        "Image clé : série source indisponible.",
        "Key image: source series unavailable.",
    ),
    (
        "image en cours de calcul, réessayez",
        "image still being computed, try again",
    ),
    ("Image clé non créée : {e}", "Key image not made: {e}"),
    ("Images clés reconstruites", "Reconstructed key images"),
    ("image reconstruite", "reconstructed image"),
    (
        "image reconstruite, épaisseur {mode} de {mm} mm",
        "reconstructed image, {mode} slab of {mm} mm",
    ),
    ("capture de la vue", "capture of the view"),
    (
        "Pixels nets : chaque pixel dessiné en carré, sans lissage entre pixels (images, TEP et dose ; retenu pour les prochaines sessions)",
        "Sharp pixels: each pixel drawn as a square, without smoothing between pixels (images, PET and dose; kept for the next sessions)",
    ),
    ("Rotation 90°", "Rotate 90°"),
    ("MPR", "MPR"),
    ("Miroir horizontal", "Flip horizontally"),
    ("Miroir vertical", "Flip vertically"),
    (" img/s", " fps"),
    ("Ciné", "Cine"),
    ("Vitesse", "Speed"),
    ("Vitesse et sens du ciné", "Cine speed and direction"),
    ("Sens inverse", "Backwards"),
    (
        "Défile de la dernière coupe vers la première",
        "Plays from the last slice to the first",
    ),
    ("Manipulation", "Navigation"),
    ("W/L", "W/L"),
    ("Autres mesures", "More measurements"),
    ("Orientation et capture", "Orientation and capture"),
    (
        "Disposition et synchronisation",
        "Layout and synchronisation",
    ),
    ("Lignes de référence", "Reference lines"),
    ("Disposition", "Layout"),
    ("Disposition {n}", "Layout {n}"),
    ("Reconstruction multiplanaire", "Multiplanar reconstruction"),
    (
        "Lignes de référence : intersection de l'image active avec les autres viewports",
        "Reference lines: where the active image cuts the other viewports",
    ),
    ("Synchro coupes", "Sync slices"),
    ("Synchro W/L", "Sync W/L"),
    (
        "Les autres viewports suivent la position de l'image active (séries parallèles du même repère)",
        "Other viewports follow the position of the active image (parallel series of one frame of reference)",
    ),
    (
        "Les autres viewports de même modalité prennent le fenêtrage de l'image active",
        "Other viewports of the same modality take the window of the active image",
    ),
    ("Capture PNG", "PNG capture"),
    ("Tags DICOM", "DICOM tags"),
    ("Tags DICOM de la série", "DICOM tags of the series"),
    ("Instance précédente", "Previous instance"),
    ("Instance suivante", "Next instance"),
    ("Instance {n} / {total}", "Instance {n} / {total}"),
    ("Chargement des métadonnées…", "Loading the metadata…"),
    ("Aucune instance", "No instance"),
    ("Fermer", "Close"),
    (
        "Rechercher un tag, un nom ou une valeur",
        "Search a tag, a name or a value",
    ),
    ("{n} / {total} attribut(s)", "{n} / {total} attribute(s)"),
    ("Tag", "Tag"),
    ("Valeur", "Value"),
    // Segmentation panel
    ("Pinceau", "Brush"),
    ("Gomme", "Eraser"),
    ("Seuil", "Threshold"),
    ("Ciseaux", "Scissors"),
    ("Remplir", "Fill"),
    ("Crayon", "Pencil"),
    (
        "Tracer un contour fermé : il est rempli au relâchement (Maj : effacer).",
        "Draw a closed contour: it is filled on release (Shift: erase).",
    ),
    ("Rayon (mm)", "Radius (mm)"),
    ("Segmentations", "Segmentations"),
    (
        "Nouvelle segmentation superposée",
        "New overlaid segmentation",
    ),
    ("+ Nouvelle", "+ New"),
    ("Nom de la segmentation", "Segmentation name"),
    (
        "Aller à la coupe du milieu du segment",
        "Go to the middle slice of the segment",
    ),
    (
        "Aller à la coupe du grand axe",
        "Go to the slice of the long axis",
    ),
    ("{n} voxels", "{n} voxels"),
    ("valeurs en attente", "values pending"),
    ("en pixels", "in pixels"),
    (
        "Composante solide : {v} mm³ · Ø {d} mm",
        "Solid component: {v} mm³ · Ø {d} mm",
    ),
    (
        "Proposition selon la grille du dépistage initial de Lung-RADS v2022 : les examens antérieurs ne sont pas pris en compte.",
        "Proposed by the Lung-RADS v2022 initial screening grid: prior exams are not taken into account.",
    ),
    ("calcification bénigne", "benign calcification"),
    ("graisse", "fat"),
    ("solide, Ø moyen {d} mm", "solid, mean Ø {d} mm"),
    (
        "juxtapleural, Ø moyen {d} mm",
        "juxtapleural, mean Ø {d} mm",
    ),
    ("voie aérienne sous-segmentaire", "subsegmental airway"),
    (
        "voie aérienne segmentaire ou plus proximale",
        "segmental or more proximal airway",
    ),
    (
        "partiellement solide, Ø moyen {d} mm, composante solide Ø {s} mm",
        "part-solid, mean Ø {d} mm, solid component Ø {s} mm",
    ),
    (
        "partiellement solide, Ø moyen {d} mm",
        "part-solid, mean Ø {d} mm",
    ),
    ("non solide, Ø moyen {d} mm", "non-solid, mean Ø {d} mm"),
    ("kyste à paroi épaisse", "thick-walled cyst"),
    ("kyste multiloculaire", "multilocular cyst"),
    ("spiculé", "spiculated"),
    (
        "plusieurs morceaux sur la coupe du grand axe, mesurés ensemble",
        "several pieces on the long axis slice, measured together",
    ),
    ("« {q} »", "“{q}”"),
    (
        "sans réponse, compté « non » : {questions}",
        "unanswered, counted as “no”: {questions}",
    ),
    (
        "kyste à paroi fine uniloculaire : non classé dans Lung-RADS",
        "thin-walled unilocular cyst: not classified in Lung-RADS",
    ),
    (
        "kyste avec opacité : à classer par le lecteur",
        "cyst with opacity: to be classed by the reader",
    ),
    (
        "constat hors de la grille : à classer par le lecteur",
        "finding outside the grid: to be classed by the reader",
    ),
    (
        "pas de proposition : type de constat sans réponse",
        "no proposal: finding type not answered",
    ),
    (
        "pas de proposition : « {q} » sans réponse",
        "no proposal: “{q}” not answered",
    ),
    (
        "pas de proposition : segment vide, sans taille",
        "no proposal: empty segment, no size",
    ),
    (
        "pas de proposition : taille en pixels seulement (série sans géométrie)",
        "no proposal: size in pixels only (series without geometry)",
    ),
    (
        "pas de proposition : composante solide inconnue (valeurs en attente)",
        "no proposal: solid component unknown (values pending)",
    ),
    ("Catégorie retenue", "Retained category"),
    ("Proposition", "Proposal"),
    ("proposé : {c}", "proposed: {c}"),
    ("aucune", "none"),
    ("Lung-RADS de l'examen : {c}", "Exam Lung-RADS: {c}"),
    (
        "Catégorie Lung-RADS la plus haute des segments (choix du lecteur, sinon proposition)",
        "Highest Lung-RADS category of the segments (the reader's choice, else the proposal)",
    ),
    (
        "Catégorie Lung-RADS retenue du segment",
        "Retained Lung-RADS category of the segment",
    ),
    (
        "Lung-RADS désactivé pour ce workflow : {e}",
        "Lung-RADS disabled for this workflow: {e}",
    ),
    (
        "Catégorie Lung-RADS v2022 proposée pour chaque nodule.",
        "Lung-RADS v2022 category proposed for each nodule.",
    ),
    ("Mesures du segment", "Measurements of the segment"),
    ("Masquer le segment", "Hide the segment"),
    ("Afficher le segment", "Show the segment"),
    (
        "Supprimer cette segmentation ? Les modifications non exportées seront perdues.",
        "Delete this segmentation? Changes not exported will be lost.",
    ),
    (
        "Aucune série segmentable dans le viewport actif.",
        "No series to segment in the active viewport.",
    ),
    ("Couleur du segment", "Segment colour"),
    ("Nom du segment", "Segment name"),
    (
        "Nom donné par la caractérisation : modifier la caractérisation pour le changer",
        "Name given by the characterization: change the characterization to change it",
    ),
    ("Masquer", "Hide"),
    ("Afficher", "Show"),
    ("Verrouiller", "Lock"),
    ("Déverrouiller", "Unlock"),
    ("Supprimer le segment", "Delete the segment"),
    ("Modifier la caractérisation", "Edit the characterisation"),
    ("À caractériser", "To characterise"),
    ("+ Segment", "+ Segment"),
    ("Opacité", "Opacity"),
    ("Contour", "Outline"),
    (
        "Remplit les coupes vides entre deux coupes contourées du segment actif, dans l'orientation de la vue active (axiale, coronale, sagittale ou oblique)",
        "Fills the empty slices between two drawn slices of the active segment, in the orientation of the active view (axial, coronal, sagittal or oblique)",
    ),
    (
        "Interpolation : {n} coupe(s) {orientation} complétée(s).",
        "Interpolation: {n} {orientation} slice(s) filled.",
    ),
    ("axiales", "axial"),
    ("coronales", "coronal"),
    ("sagittales", "sagittal"),
    ("obliques", "oblique"),
    ("Interpoler entre les coupes", "Interpolate between slices"),
    ("Annuler (Ctrl+Z)", "Undo (Ctrl+Z)"),
    ("↶ Annuler", "↶ Undo"),
    ("Rétablir (Ctrl+Maj+Z)", "Redo (Ctrl+Shift+Z)"),
    ("↷ Rétablir", "↷ Redo"),
    (
        "Génère la segmentation (SEG) et les caractérisations (SR), vérifiées et complètes ; « Exporter vers le PACS » les envoie",
        "Generates the segmentation (SEG) and the characterisations (SR), verified and complete; “Export to the PACS” sends them",
    ),
    ("Terminer : SEG + SR", "Complete: SEG + SR"),
    ("Aucun segment à mettre", "No segment to add"),
    ("✓ Aucun segment à mettre", "✓ No segment to add"),
    (
        "Confirme que la série ne contient aucun segment à mettre : « Terminer » génère alors un SR sans segmentation",
        "Confirms that the series holds no segment to add: “Complete: SEG + SR” then generates a SR without segmentation",
    ),
    (
        "Aucun segment dessiné : peindre un segment, ou confirmer « Aucun segment à mettre ».",
        "No segment drawn: paint a segment, or confirm “No segment to add”.",
    ),
    (
        "Terminé : rapport (SR) « aucun segment » généré, vérifié et complet, sans segmentation (SEG) ; « Exporter vers le PACS » l'envoie.",
        "Completed: “no segment” report (SR) generated, verified and complete, without segmentation (SEG); “Export to the PACS” sends it.",
    ),
    (
        "Rapport (SR {state}) « aucun segment » enregistré sur le PACS.",
        "“No segment” report (SR {state}) stored on the PACS.",
    ),
    (
        "Rapport « aucun segment » chargé : la série a été lue sans segment à mettre.",
        "“No segment” report loaded: the series was read with no segment to add.",
    ),
    (
        "{n} segment(s) à caractériser.",
        "{n} segment(s) to characterise.",
    ),
    ("Envoi…", "Sending…"),
    ("Exporter vers le PACS", "Export to the PACS"),
    (
        " Segments qui se chevauchent : répartis en {n} couches.",
        " Overlapping segments: spread over {n} layers.",
    ),
    ("probabilité", "probability"),
    ("occupation", "occupancy"),
    (
        " Segmentation fractionnaire ({kind}) : affichée à partir de 50 %, son opacité suivant la fraction.",
        " Fractional segmentation ({kind}): shown from 50 %, its opacity following the fraction.",
    ),
    (
        " Ses valeurs varient (carte de valeurs) : fenêtre et couleurs se règlent sous ses segments, la valeur s'affiche sous le pointeur.",
        " Its values vary (value map): window and colours are set under its segments, the value is shown under the pointer.",
    ),
    (
        " {n} segment(s) numéroté(s) au-delà de 255 ignoré(s).",
        " {n} segment(s) numbered above 255 left out.",
    ),
    (
        " {n} suivi(s) de segment à UID invalide ignoré(s).",
        " {n} segment tracking UID(s) that are not valid UIDs ignored.",
    ),
    (
        "uidPrefix de config.json refusé, {e}. Aucune segmentation ni aucun rapport ne peut être enregistré.",
        "uidPrefix of config.json refused, {e}. No segmentation nor report can be saved.",
    ),
    ("Télécharger", "Download"),
    (
        "Télécharge la segmentation (SEG) et ses caractérisations (SR) en fichiers DICOM",
        "Downloads the segmentation (SEG) and its characterizations (SR) as DICOM files",
    ),
    (
        "La segmentation ou ses caractérisations ont changé depuis « Terminer » : terminer de nouveau avant de télécharger.",
        "The segmentation or its characterizations changed since « Finish »: finish again before downloading.",
    ),
    ("Téléchargé : {file}.", "Downloaded: {file}."),
    ("Téléchargement impossible : {e}", "Download failed: {e}"),
    (
        "La segmentation enregistrée sur le PACS n'a pas pu être relue ({e}) : seules les caractérisations (SR) sont téléchargées.",
        "The segmentation stored on the PACS could not be read back ({e}): only the characterizations (SR) are downloaded.",
    ),
    ("Album en lecture seule", "Read-only album"),
    (
        "Interpolation : aucune coupe à compléter.",
        "Interpolation: no slice to fill.",
    ),
    (
        "Interpolation : {n} coupe(s) complétée(s).",
        "Interpolation: {n} slice(s) filled.",
    ),
    // Questionnaire
    ("Caractérisation du segment", "Segment characterisation"),
    ("Caractérisation · ", "Characterisation · "),
    ("Commentaire", "Comment"),
    ("Annuler", "Cancel"),
    ("Enregistrer", "Save"),
    // Measurements panel
    ("Mesures", "Measurements"),
    ("Libellé", "Label"),
    ("Afficher la coupe", "Show the slice"),
    ("Supprimer", "Delete"),
    ("Aucune mesure.", "No measurement."),
    ("Exporter en CSV", "Export as CSV"),
    ("Exporter en PNG", "Export as PNG"),
    (
        "Guide et éditeur de workflow sans code : créer le fichier JSON d'un questionnaire",
        "No-code workflow guide and editor: create the JSON file of a questionnaire",
    ),
    ("Éditeur de workflow", "Workflow editor"),
    (
        "Télécharge les zones et les mesures (ANN) en fichier DICOM",
        "Downloads the zones and measurements (ANN) as a DICOM file",
    ),
    (
        "Télécharge les zones et les mesures (ANN) et leurs caractérisations (SR) en fichiers DICOM",
        "Downloads the zones and measurements (ANN) and their characteristics (SR) as DICOM files",
    ),
    ("Retour", "Back"),
    ("Revenir au zoom précédent", "Back to the previous zoom"),
    (
        "Glisser sur le graphique pour zoomer sur une zone.",
        "Drag over the chart to zoom on an area.",
    ),
    (
        "Enregistre les mesures sur le PACS (DICOM SR, TID 1500)",
        "Saves the measurements to the PACS (DICOM SR, TID 1500)",
    ),
    ("Enregistrer sur le PACS (SR)", "Save to the PACS (SR)"),
    ("Longueur ", "Length "),
    ("Texte de la flèche", "Arrow text"),
    // Viewport
    ("Coupe", "Slice"),
    ("Coupe ", "Slice "),
    ("Lum. ", "Bright. "),
    ("indice", "index"),
    (" · Contr. ", " · Contr. "),
    ("Ép. ", "Thk. "),
    ("Oblique ", "Oblique "),
    ("MIP ", "MIP "),
    ("MinIP ", "MinIP "),
    ("Moy. ", "Mean "),
    (" coupes)", " slices)"),
    ("Épaisseur en calcul", "Slab being computed"),
    ("Aperçu", "Preview"),
    ("Déplacer le point du réticule", "Move the crosshair point"),
    (
        "Tourner les plans (Maj : par pas de 15°)",
        "Rotate the planes (Shift: in 15° steps)",
    ),
    ("Déplacer ce plan", "Move this plane"),
    ("Épaisseur", "Slab"),
    ("Épaisseur (MIP, MinIP, moyenne)", "Slab (MIP, MinIP, mean)"),
    ("Mode de projection", "Projection mode"),
    ("Coupe fine, sans épaisseur", "Thin slice, no slab"),
    (
        "Projection d'intensité maximale",
        "Maximum intensity projection",
    ),
    (
        "Projection d'intensité minimale",
        "Minimum intensity projection",
    ),
    ("Moyenne", "Mean"),
    (
        "Moyenne des valeurs dans l'épaisseur",
        "Mean of the values within the slab",
    ),
    (
        "Maj + clic : les trois plans MPR",
        "Shift + click: all three MPR planes",
    ),
    ("Épaisseur indisponible : {why}", "No slab: {why}"),
    ("aucune série", "no series"),
    ("vue 3D", "3D view"),
    ("rapport ou document", "report or document"),
    ("lame entière", "whole slide"),
    ("images couleur", "colour images"),
    ("dose RT", "RT dose"),
    ("une seule image", "a single image"),
    ("Fenêtres CT", "CT windows"),
    ("Fenêtres CT indisponibles : {why}", "No CT windows: {why}"),
    ("pas un scanner", "not a CT"),
    ("série en chargement", "series loading"),
    ("Foie", "Liver"),
    ("Cerveau", "Brain"),
    ("Dose : plan central", "Dose: central plane"),
    ("moy.", "mean"),
    ("plan central", "central plane"),
    ("Chargement…", "Loading…"),
    ("Chargement de la lame…", "Loading the slide…"),
    ("Zones", "Zones"),
    (
        " {n} zone(s) non caractérisée(s) : absente(s) du SR.",
        " {n} zone(s) not characterised: left out of the SR.",
    ),
    ("Zone {n}", "Zone {n}"),
    ("Couleur de la zone", "Zone colour"),
    ("Nom de la zone", "Zone name"),
    ("Supprimer la zone", "Delete the zone"),
    (
        "Revenir au choix du workflow ; les zones sont conservées",
        "Back to the choice of workflow; the zones are kept",
    ),
    (
        "Tracer un contour fermé : il est ajouté à la zone au relâchement (Maj : retirer).",
        "Draw a closed contour: it is added to the zone on release (Shift: remove).",
    ),
    (
        "La précision du tracé suit le zoom : zoomer pour un bord plus fin.",
        "The precision follows the zoom: zoom in for a finer edge.",
    ),
    ("Rayon (px écran)", "Radius (screen px)"),
    ("+ Zone", "+ Zone"),
    (
        "{n} zone(s) à caractériser.",
        "{n} zone(s) to characterise.",
    ),
    (
        "{z} zone(s) et {m} mesure(s) chargée(s).",
        "{z} zone(s) and {m} measurement(s) loaded.",
    ),
    (
        "{z} zone(s), {m} mesure(s) (ANN) et {n} caractérisation(s) (SR) enregistrées sur le PACS.{note}",
        "{z} zone(s), {m} measurement(s) (ANN) and {n} characterisation(s) (SR) stored on the PACS.{note}",
    ),
    (
        "{n} mesure(s) enregistrée(s) sur le PACS (SR, et ANN pour les lames){note}.",
        "{n} measurement(s) stored on the PACS (SR, and ANN for slides){note}.",
    ),
    (
        "Envoie les zones et les mesures (ANN) et les caractérisations (SR) au PACS",
        "Sends the zones and measurements (ANN) and the characterisations (SR) to the PACS",
    ),
    (
        "Envoie les zones et les mesures (ANN) au PACS",
        "Sends the zones and measurements (ANN) to the PACS",
    ),
    ("Terminer : ANN + SR", "Complete: ANN + SR"),
    ("Enregistrer les zones (ANN)", "Store the zones (ANN)"),
    ("Caractérisation de la zone", "Zone characterisation"),
    (
        "{n} question(s) par zone, enregistrées en SR avec les annotations (ANN).",
        "{n} question(s) per zone, stored in an SR with the annotations (ANN).",
    ),
    (
        "Zones nommées librement, enregistrées en annotations (ANN).",
        "Freely named zones, stored as annotations (ANN).",
    ),
    ("Niveau {n}/{total}", "Level {n}/{total}"),
    ("Grossissement ×{m}", "Magnification ×{m}"),
    (
        "MPR indisponible pour une lame de microscopie.",
        "MPR is not available for a microscopy slide.",
    ),
    (
        "Les outils de segmentation et de mesure ne sont pas encore disponibles pour les lames de microscopie.",
        "Segmentation and measurement tools are not available for microscopy slides yet.",
    ),
    ("Image illisible : {e}", "Unreadable image: {e}"),
    (
        "Table de couleurs illisible : {e}",
        "Unreadable colour table: {e}",
    ),
    // Frames the server transcodes, or refuses to (transcoding.rs)
    ("pas de décodeur local", "no local decoder"),
    (
        "pas de décodeur local pour cette variante : {reason}",
        "no local decoder for this variant: {reason}",
    ),
    (
        "Décodé par le serveur : {syntax} — {reason}",
        "Decoded by the server: {syntax} — {reason}",
    ),
    (
        "{syntax} : {reason}, et le serveur refuse de transcoder (HTTP {status})",
        "{syntax}: {reason}, and the server refuses to transcode (HTTP {status})",
    ),
    (
        "{syntax}, transcodé par le serveur : {e}",
        "{syntax}, transcoded by the server: {e}",
    ),
    (
        "le serveur n'a pas donné la syntaxe de transfert de la frame",
        "the server did not give the frame's transfer syntax",
    ),
    // Status messages
    (
        "Segmentation enregistrée sur le PACS ({n} frames).",
        "Segmentation stored on the PACS ({n} frames).",
    ),
    (
        "Échec : instance refusée par le PACS (code {n}).",
        "Failed: instance rejected by the PACS (code {n}).",
    ),
    (
        "Échec : rapport refusé par le PACS (code {n}).",
        "Failed: report rejected by the PACS (code {n}).",
    ),
    ("Échec de l'envoi : {e}", "Upload failed: {e}"),
    ("Export impossible : {e}", "Export failed: {e}"),
    ("Rapport impossible : {e}", "Report failed: {e}"),
    (
        "Aucun segment caractérisé : ouvrir le questionnaire d'un segment (?).",
        "No characterised segment: open the questionnaire of a segment (?).",
    ),
    (
        "Segmentation (SEG) et {n} caractérisation(s) (SR {state}) enregistrées sur le PACS.{note}",
        "Segmentation (SEG) and {n} characterisation(s) (SR {state}) stored on the PACS.{note}",
    ),
    (
        "{n} caractérisation(s) (SR {state}) enregistrée(s) sur le PACS ; la segmentation (SEG), inchangée, n'est pas renvoyée.{note}",
        "{n} characterisation(s) (SR {state}) stored on the PACS; the segmentation (SEG), unchanged, is not sent again.{note}",
    ),
    ("vérifié", "verified"),
    ("brouillon", "draft"),
    (
        "Segmentation (SEG) et caractérisations (SR) vérifiées déjà enregistrées sur le PACS, sans changement.",
        "Segmentation (SEG) and verified characterisations (SR) already stored on the PACS, unchanged.",
    ),
    (
        "Terminé : segmentation (SEG) et {n} caractérisation(s) (SR) générées, vérifiées et complètes ; « Exporter vers le PACS » les envoie.{note}",
        "Completed: segmentation (SEG) and {n} characterisation(s) (SR) generated, verified and complete; “Export to the PACS” sends them.{note}",
    ),
    (
        "Terminé : {n} caractérisation(s) (SR) générée(s), vérifiée(s) et complète(s), sur la segmentation (SEG) déjà enregistrée ; « Exporter vers le PACS » les envoie.{note}",
        "Completed: {n} characterisation(s) (SR) generated, verified and complete, on the segmentation (SEG) already stored; “Export to the PACS” sends them.{note}",
    ),
    (
        "La segmentation ou ses caractérisations ont changé depuis « Terminer » : terminer de nouveau avant d'exporter.",
        "The segmentation or its characterisations changed since “Complete: SEG + SR”: complete again before exporting.",
    ),
    (
        "Segmentation déjà enregistrée sur le PACS : inchangée, elle n'est pas renvoyée.",
        "Segmentation already stored on the PACS: unchanged, it is not sent again.",
    ),
    (
        " {n} segment(s) non caractérisé(s) : absent(s) du SR.",
        " {n} segment(s) not characterised: not in the SR.",
    ),
    (
        "Segmentation chargée : « {name} », {count} segment(s) ; {layers} segmentation(s) sur la série.",
        "Segmentation loaded: “{name}”, {count} segment(s); {layers} segmentation(s) on the series.",
    ),
    (
        " Lue frame par frame : le serveur ne fournit pas son fichier DICOM.",
        " Read frame by frame: the server does not provide its DICOM file.",
    ),
    (
        " La SEG ne nomme pas sa série : retrouvée par les images qu'elle cite.",
        " The SEG does not name its series: found by the images it lists.",
    ),
    (
        " La SEG ne nomme pas sa série : retrouvée par sa géométrie (même repère, une coupe sous chaque frame).",
        " The SEG does not name its series: found by its geometry (same frame of reference, a slice under every frame).",
    ),
    (
        "requête bloquée ou interrompue",
        "request blocked or interrupted",
    ),
    (
        "Segmentation illisible : le serveur ne fournit ni son fichier DICOM ({cause}) ni ses métadonnées ({e}).",
        "Unreadable segmentation: the server provides neither its DICOM file ({cause}) nor its metadata ({e}).",
    ),
    (
        "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et ses métadonnées ne disent pas quel segment ni quelle coupe porte chaque frame ({described} décrite(s) sur {frames}) ; certains serveurs les omettent pour les grosses segmentations.",
        "Unreadable segmentation: the server does not provide its DICOM file ({cause}), and its metadata does not say which segment and slice each frame holds ({described} of {frames} described); some servers leave this out of large segmentations.",
    ),
    (
        "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et ses métadonnées sont inutilisables ({e}).",
        "Unreadable segmentation: the server does not provide its DICOM file ({cause}), and its metadata cannot be used ({e}).",
    ),
    (
        "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et la lecture de ses {frames} frames a échoué ({e}).",
        "Unreadable segmentation: the server does not provide its DICOM file ({cause}), and reading its {frames} frames failed ({e}).",
    ),
    (
        "Segmentation déjà chargée : « {name} ».",
        "Segmentation already loaded: “{name}”.",
    ),
    (
        "{n} mesure(s) enregistrée(s) sur le PACS en DICOM SR{note}.",
        "{n} measurement(s) stored on the PACS as DICOM SR{note}.",
    ),
    ("aucune mesure enregistrable", "no measurement can be saved"),
    (
        "{n} mesure(s) non incluse(s) : {why}",
        "{n} measurement(s) not included: {why}",
    ),
    ("série non ouverte", "series not open"),
    ("non placée", "not placed"),
    (
        "série sans repère patient",
        "series without a patient frame of reference",
    ),
    ("forme invalide", "invalid shape"),
    (
        "statistiques TEP non incluses : TEP non affichée",
        "PET statistics not included: PET not shown",
    ),
    (
        "statistiques de dose non incluses : dose non affichée",
        "dose statistics not included: dose not shown",
    ),
    (
        "statistiques d'écart de dose non incluses : aucun concept DICOM ne les décrit",
        "dose error statistics not included: no DICOM concept describes them",
    ),
    (
        "statistiques non incluses : plan MPR fermé",
        "statistics not included: MPR plane closed",
    ),
    (
        "{n} non placée(s) : aucune image de l'étude ne les porte.",
        "{n} not placed: no image of the study holds them.",
    ),
    (
        "non placée : aucune série de son repère patient dans l'étude",
        "not placed: no series of its patient frame of reference in the study",
    ),
    (
        "non placée : sur aucune coupe, et ses points ne forment pas un plan",
        "not placed: on no slice, and its points do not form a plane",
    ),
    (
        "non placée : hors des séries de son repère patient",
        "not placed: outside the series of its patient frame of reference",
    ),
    ("Enregistrement impossible : {e}", "Cannot save: {e}"),
    ("{n} mesure(s) chargée(s).", "{n} measurement(s) loaded."),
    (
        "{n} mesure(s) chargée(s) ; {m} introuvable(s).",
        "{n} measurement(s) loaded; {m} not found.",
    ),
    ("Chargement impossible : {e}", "Cannot load: {e}"),
    (
        "{n} caractérisation(s) de segment chargée(s).",
        "{n} segment characterisation(s) loaded.",
    ),
    (
        "MPR : aucune série dans le viewport actif.",
        "MPR: no series in the active viewport.",
    ),
    ("MPR : chargement des images…", "MPR: loading images…"),
    ("MPR indisponible : {e}", "MPR unavailable: {e}"),
    (
        "MPR indisponible : {e} ; 3D seule.",
        "MPR unavailable: {e}; 3D only.",
    ),
    // Segmentation workflows
    ("Workflow", "Workflow"),
    (
        "Segmentation libre (sans questionnaire)",
        "Free segmentation (no questionnaire)",
    ),
    (
        "Choisir le workflow à suivre pour segmenter la série active.",
        "Choose the workflow to follow to segment the active series.",
    ),
    (
        "Le workflow « {w} » ne s'applique pas aux séries {m}.",
        "The workflow “{w}” does not apply to {m} series.",
    ),
    (
        "{n} question(s) par segment, enregistrées en SR avec la SEG.",
        "{n} question(s) per segment, saved as an SR with the SEG.",
    ),
    (
        "Segments nommés librement, exportés en SEG.",
        "Segments named freely, exported as a SEG.",
    ),
    (
        "Fichier JSON contenant un characteristicOptionsList",
        "JSON file holding a characteristicOptionsList",
    ),
    ("Importer un workflow…", "Import a workflow…"),
    ("{n} workflow(s) importé(s).", "{n} workflow(s) imported."),
    ("Import impossible : {e}", "Import failed: {e}"),
    (
        "Retirer ce workflow importé de ce navigateur",
        "Remove this imported workflow from this browser",
    ),
    ("Retirer", "Remove"),
    ("Démarrer la segmentation", "Start segmenting"),
    ("Workflow suivi", "Workflow followed"),
    (
        "Revenir au choix du workflow ; les segmentations sont conservées",
        "Back to the choice of workflow; segmentations are kept",
    ),
    ("Changer", "Change"),
    // Structured report cell
    ("Sommaire", "Contents"),
    ("Document", "Document"),
    ("Arborescence", "Tree"),
    ("Chargement du rapport…", "Loading the report…"),
    ("Rapport illisible : {e}", "Unreadable report: {e}"),
    ("série SR vide", "empty SR series"),
    ("Rapport structuré", "Structured report"),
    ("Vérifié", "Verified"),
    ("Non vérifié", "Unverified"),
    ("Complet", "Complete"),
    ("Partiel", "Partial"),
    ("Région ({shape})", "Region ({shape})"),
    ("Image", "Image"),
    ("Segment {n}", "Segment {n}"),
    ("Point 3D", "3D point"),
    ("point", "point"),
    ("points", "points"),
    ("polyligne", "polyline"),
    ("polygone", "polygon"),
    ("cercle", "circle"),
    ("ellipse", "ellipse"),
    ("forme", "shape"),
    ("Annotations", "Annotations"),
    ("Objet DICOM", "DICOM object"),
    ("voir {id}", "see {id}"),
    ("Aucune section", "No section"),
    ("Replier", "Fold"),
    ("Déplier", "Unfold"),
    ("Instance du rapport", "Report instance"),
    ("Instance {n}", "Instance {n}"),
    ("Référence hors de l'étude", "Reference outside the study"),
    (
        "Image introuvable dans l'étude",
        "Image not found in the study",
    ),
    (
        "Segmentation introuvable dans l'étude",
        "Segmentation not found in the study",
    ),
    ("{n} coupes TEP illisibles", "{n} unreadable PET slices"),
    ("la série ne se charge pas", "the series does not load"),
    ("TEP affichée seule : {e}", "PET shown alone: {e}"),
    (
        "La TEP n'a pas de repère patient : TEP affichée seule",
        "The PET has no frame of reference: PET shown alone",
    ),
    (
        "Aucune série anatomique dans le repère de la TEP : TEP affichée seule",
        "No anatomical series in the frame of reference of the PET: PET shown alone",
    ),
    ("Poids", "Weight"),
    ("Dose injectée", "Injected dose"),
    ("Délai depuis l'injection", "Time since injection"),
    ("heure de la série", "series time"),
    (
        "heure d'acquisition GE (privée)",
        "GE acquisition time (private)",
    ),
    ("première acquisition", "first acquisition"),
    ("Heure de référence", "Reference time"),
    ("Radiopharmaceutique", "Radiopharmaceutical"),
    (
        "Images non corrigées de l'atténuation",
        "Images not corrected for attenuation",
    ),
    (
        "Images non corrigées de la décroissance",
        "Images not corrected for decay",
    ),
    (
        "Unités {u} non convertibles en SUV",
        "Units {u} cannot be converted to SUV",
    ),
    ("Poids du patient absent", "Patient weight missing"),
    (
        "Poids du patient invraisemblable ({w} kg)",
        "Implausible patient weight ({w} kg)",
    ),
    ("Dose injectée absente", "Injected dose missing"),
    (
        "Dose injectée invraisemblable ({d} Bq)",
        "Implausible injected dose ({d} Bq)",
    ),
    (
        "Demi-vie du radionucléide absente",
        "Radionuclide half-life missing",
    ),
    ("Heure d'injection absente", "Injection time missing"),
    ("Heure d'acquisition absente", "Acquisition time missing"),
    (
        "Injection postérieure à l'acquisition",
        "Injection after the acquisition",
    ),
    (
        "Acquisition plus de 24 h après l'injection ({h} h)",
        "Acquisition more than 24 h after the injection ({h} h)",
    ),
    (
        "TEP max {max} · moy {mean} {u}",
        "PET max {max} · mean {mean} {u}",
    ),
    ("TEP", "PET"),
    ("Fer chaud", "Hot iron"),
    ("Arc-en-ciel", "Rainbow"),
    ("Gris", "Grey"),
    ("Gris inversé", "Inverted grey"),
    ("Aucune", "None"),
    ("Table de couleurs", "Colour table"),
    ("Carte de valeurs", "Value map"),
    ("Couleurs", "Colours"),
    ("Min", "Min"),
    ("Max", "Max"),
    ("Fenêtre", "Window"),
    ("Borne basse", "Lower bound"),
    ("Borne haute", "Upper bound"),
    (
        "Chargement de la TEP : {n} / {t}",
        "Loading the PET: {n} / {t}",
    ),
    ("TEP indisponible : {e}", "PET unavailable: {e}"),
    ("SUV indisponible : {r}", "SUV unavailable: {r}"),
    ("Valeurs en {u}", "Values in {u}"),
    ("TEP : chargement {p} %", "PET: loading {p} %"),
    ("TEP absente de cette coupe", "No PET on this slice"),
    ("{i} images", "{i} images"),
    ("Série {n}", "Series {n}"),
    // RT Structure Sets
    ("RT Struct", "RT Struct"),
    ("Replier le panneau", "Collapse the panel"),
    ("Déplier le panneau", "Expand the panel"),
    (
        "Glisser pour changer la largeur du panneau (double-clic : largeur par défaut)",
        "Drag to change the width of the panel (double-click: default width)",
    ),
    ("Structures RT", "RT structures"),
    ("Structure set", "Structure set"),
    ("Série RTSTRUCT vide", "Empty RTSTRUCT series"),
    ("RTSTRUCT illisible : {e}", "Unreadable RTSTRUCT: {e}"),
    ("RTSTRUCT indisponible : {e}", "RTSTRUCT unavailable: {e}"),
    (
        "Instances du RTSTRUCT indisponibles : {e}",
        "RTSTRUCT instances unavailable: {e}",
    ),
    (
        "Structures chargées : « {name} », {n} structure(s) affichable(s) sur {total}.",
        "Structures loaded: “{name}”, {n} of {total} structure(s) can be drawn.",
    ),
    (
        "Structures RT : glisser vers un viewport ou double-cliquer pour les voir sur leur série",
        "RT structures: drag to a viewport or double-click to see them over their series",
    ),
    (
        "Structure dans un autre repère que la série",
        "Structure in another frame of reference than the series",
    ),
    ("Structure sans contour", "Structure without contours"),
    ("Contours non pris en charge", "Unsupported contours"),
    ("série de référence", "referenced series"),
    ("série n° {n}", "series {n}"),
    (
        "sur la {on}, pas dans la case active",
        "on the {on}, not in the active cell",
    ),
    ("Instance du structure set", "Structure set instance"),
    ("Aller à la structure", "Go to the structure"),
    ("Masquer la structure", "Hide the structure"),
    ("Tout montrer", "Show all"),
    ("Tout masquer", "Hide all"),
    ("Niveau sur chaque ligne", "Level on each line"),
    ("Afficher la structure", "Show the structure"),
    ("Retirer ce structure set", "Remove this structure set"),
    (
        "Aucun RTSTRUCT chargé : double-cliquer une série RTSTRUCT.",
        "No RTSTRUCT loaded: double-click an RTSTRUCT series.",
    ),
    (
        "Aucune dose ne peut être superposée à la série de la case active : double-cliquer une série RTDOSE pour l'ouvrir.",
        "No dose can be overlaid on the active cell's series: double-click an RTDOSE series to open it.",
    ),
    (
        "Aucune TEP ne peut être fusionnée sur la série de la case active : double-cliquer une série TEP pour l'ouvrir.",
        "No PET can be fused onto the active cell's series: double-click a PET series to open it.",
    ),
    (
        "La case active ne montre pas de série d'images.",
        "The active cell shows no image series.",
    ),
    ("Remplissage", "Fill"),
    ("{n} avis", "{n} notice(s)"),
    (
        "Structure {roi} : contour {n} illisible, ignoré",
        "Structure {roi}: contour {n} unreadable, skipped",
    ),
    (
        "Structure {roi} : nombre de points du contour {n} incohérent",
        "Structure {roi}: inconsistent point count in contour {n}",
    ),
    (
        "Structure {roi} : aucun contour",
        "Structure {roi}: no contour",
    ),
    (
        "Contours d'une structure {roi} non déclarée, ignorés",
        "Contours of an undeclared structure {roi}, skipped",
    ),
    (
        "Structure {roi} : contours {kind} non affichés",
        "Structure {roi}: {kind} contours not drawn",
    ),
    (
        "Structure {roi} : contour {n} non plan, ignoré",
        "Structure {roi}: contour {n} not planar, skipped",
    ),
    (
        "La série de référence du RTSTRUCT n'est pas dans l'étude",
        "The RTSTRUCT's referenced series is not in the study",
    ),
    (
        "Le RTSTRUCT n'a ni série de référence ni repère",
        "The RTSTRUCT has neither a referenced series nor a frame of reference",
    ),
    (
        "Aucune série d'images dans le repère du RTSTRUCT",
        "No image series in the RTSTRUCT's frame of reference",
    ),
    ("{n} plans de dose illisibles", "{n} unreadable dose planes"),
    ("% de la référence", "% of the reference"),
    (
        "Aucune série anatomique dans le repère de la dose : dose affichée seule",
        "No anatomical series in the dose's frame of reference: dose shown alone",
    ),
    ("Auto", "Auto"),
    ("Basse dose", "Low dose"),
    ("Carte", "Wash"),
    ("curiethérapie", "brachytherapy"),
    ("Dose : lecture du plan…", "Dose: reading the plan…"),
    ("Dose : chargement {p} %", "Dose: loading {p} %"),
    (
        "Chargement de la dose : {n} / {t}",
        "Loading the dose: {n} / {t}",
    ),
    ("Dose absente de cette coupe", "No dose on this slice"),
    ("Dose affichée seule : {e}", "Dose shown alone: {e}"),
    ("dose d'un faisceau", "dose of one beam"),
    ("Dose de référence (Gy)", "Reference dose (Gy)"),
    ("Dose indisponible : {e}", "Dose unavailable: {e}"),
    ("dose relative", "relative dose"),
    (
        "plus grand écart de la carte, en valeur absolue",
        "largest difference of the map, in absolute value",
    ),
    ("physique", "physical"),
    (
        "effective (pondérée biologiquement)",
        "effective (biologically weighted)",
    ),
    ("écart de dose (ERROR)", "dose difference (ERROR)"),
    ("effective", "effective"),
    ("écart", "difference"),
    ("non précisé", "not stated"),
    (
        "Écart min {a} {u} · max {b} {u} · moy {c} {u}",
        "Difference min {a} {u} · max {b} {u} · mean {c} {u}",
    ),
    ("Écart", "Difference"),
    ("Bleu – rouge (écart)", "Blue – red (difference)"),
    ("Carte d'écart de dose", "Dose difference map"),
    (
        "Différence signée entre deux doses (Dose Type ERROR), pas une dose délivrée : ni prescription, ni analyse dose-volume.",
        "Signed difference between two doses (Dose Type ERROR), not a delivered dose: no prescription, no dose-volume analysis.",
    ),
    ("sous-dosage", "underdose"),
    ("surdosage", "overdose"),
    ("Masquer |écart| ≤", "Hide |difference| ≤"),
    ("Écart masqué", "Hidden difference"),
    (
        "En 3D, la MIP d'un écart ne montre que les surdosages ; les isosurfaces montrent les deux signes.",
        "In 3D, the MIP of a difference shows only the overdoses; the isosurfaces show both signs.",
    ),
    ("Écart min / max", "Difference min / max"),
    (
        "Pas de dose par structure ni d'HDV calculé sur une carte d'écart de dose.",
        "No dose per structure nor computed DVH on a dose difference map.",
    ),
    ("dose vide", "empty dose"),
    ("Dose", "Dose"),
    ("en attente de la dose", "waiting for the dose"),
    ("Entrée pour ajouter", "Enter to add"),
    ("faisceau", "beam"),
    ("fraction", "fraction"),
    ("Grille", "Grid"),
    ("Haute dose", "High dose"),
    ("Instance", "Instance"),
    ("Isodoses", "Isodoses"),
    (
        "La dose n'a pas de repère patient : dose affichée seule",
        "The dose has no frame of reference: dose shown alone",
    ),
    ("la dose ne cite pas de plan", "the dose references no plan"),
    (
        "le plan ne donne pas de prescription",
        "the plan gives no prescription",
    ),
    ("lecture du plan…", "reading the plan…"),
    ("Maximum", "Maximum"),
    ("maximum de la dose ({w})", "dose maximum ({w})"),
    ("nombre de fractions inconnu", "number of fractions unknown"),
    ("Nouveau niveau", "New level"),
    ("plan d'une autre dose", "plan of another dose"),
    ("plan illisible : {e}", "unreadable plan: {e}"),
    ("plan introuvable", "plan not found"),
    ("plan", "plan"),
    ("plusieurs plans", "several plans"),
    ("point de contrôle", "control point"),
    ("prescription du plan « {p} »", "prescription of plan “{p}”"),
    (
        "prescription par fraction du plan « {p} »",
        "prescription per fraction of plan “{p}”",
    ),
    (
        "Prescriptions du plan : {l}",
        "Prescriptions of the plan: {l}",
    ),
    ("Réf. {v} {u}", "Ref. {v} {u}"),
    ("Référence", "Reference"),
    ("Retirer le niveau", "Remove the level"),
    ("saisie", "typed"),
    ("Série RTDOSE sans dose", "RTDOSE series without a dose"),
    ("Seuil bas", "Lower threshold"),
    ("sommation {s}", "summation {s}"),
    ("Sommation", "Summation"),
    ("Standard", "Standard"),
    ("Type", "Type"),
    ("Unité", "Unit"),
    ("Unités", "Units"),
    // Session of 2026-11-06.
    ("Copier", "Copy"),
    ("Copié", "Copied"),
    (
        "Aucune segmentation sur la série active.",
        "No segmentation on the active series.",
    ),
    (
        "Les segmentations, structures RT, TEP et mesures de l'étude apparaîtront ici.",
        "The study's segmentations, RT structures, PET and measurements will appear here.",
    ),
    ("Retirer cette segmentation", "Remove this segmentation"),
    ("Retirer la segmentation", "Remove the segmentation"),
    ("Retirer le structure set", "Remove the structure set"),
    ("Supprimer la segmentation", "Delete the segmentation"),
    (
        "Retirer « {name} » de l'affichage ? Elle reste sur le PACS : un double-clic sur sa série la recharge.",
        "Remove “{name}” from the display? It stays on the PACS: double-click its series to load it again.",
    ),
    (
        "Retirer « {name} » ? Ce qui n'a pas été enregistré sur le PACS sera perdu.",
        "Remove “{name}”? What has not been saved to the PACS will be lost.",
    ),
    (
        "Retirer « {name} » de l'affichage ? Il reste sur le PACS : un double-clic sur sa série le recharge.",
        "Remove “{name}” from the display? It stays on the PACS: double-click its series to load it again.",
    ),
    ("Outil de recherche uniquement", "Research use only"),
    (
        "OxideViewer n'est pas un dispositif médical : il n'a ni marquage CE ni aucune autre certification ou autorisation (FDA, UKCA…), et ne doit pas servir au diagnostic, au traitement ni à aucune décision clinique.",
        "OxideViewer is not a medical device: it has neither CE marking nor any other certification or clearance (FDA, UKCA…), and must not be used for diagnosis, treatment or any clinical decision.",
    ),
    (
        "Il ne doit être utilisé qu'à des fins de recherche.",
        "It must be used for research purposes only.",
    ),
    ("J'ai compris", "I understand"),
    ("Créer", "Create"),
    (
        "Guide et éditeur de workflow sans code, dans un nouvel onglet : créer le fichier JSON à importer",
        "Workflow guide and no-code editor, in a new tab: create the JSON file to import",
    ),
    // Encapsulated documents (DOC)
    ("Document PDF", "PDF document"),
    ("Document CDA (HL7)", "CDA document (HL7)"),
    ("Modèle 3D STL", "STL 3D model"),
    ("Modèle 3D OBJ", "OBJ 3D model"),
    ("Matériaux 3D MTL", "MTL 3D materials"),
    ("Page précédente", "Previous page"),
    ("Page {n} / {total}", "Page {n} / {total}"),
    ("Page suivante", "Next page"),
    ("Zoom arrière", "Zoom out"),
    ("Zoom avant", "Zoom in"),
    ("Ajuster à la largeur", "Fit to width"),
    ("Page entière", "Whole page"),
    ("Instance du document", "Document instance"),
    (
        "Enregistrer le document sur cet ordinateur",
        "Save the document on this computer",
    ),
    ("Page illisible", "Unreadable page"),
    (
        "Ce document ne se met pas en page ici : en voici le texte.",
        "This document is not laid out here: here is its text.",
    ),
    (
        "Ce type de document ne s'affiche pas dans la visionneuse.",
        "This kind of document cannot be shown in the viewer.",
    ),
    ("Document illisible : {e}", "Unreadable document: {e}"),
    ("Chargement du document…", "Loading the document…"),
    ("Ouverture du PDF…", "Opening the PDF…"),
    ("PDF non affiché : {e}", "PDF not shown: {e}"),
    ("série de documents vide", "empty document series"),
    (
        "Document : glisser vers un viewport ou double-cliquer pour le lire",
        "Document: drag onto a viewport or double-click to read it",
    ),
    // 3D volume rendering
    (
        "3D réservée aux séries CT et IRM.",
        "3D is reserved for CT and MR series.",
    ),
    (
        "3D indisponible : IRM sans signal.",
        "3D unavailable: MR without signal.",
    ),
    (
        "3D indisponible : valeurs hors de la plage de la 3D.",
        "3D unavailable: values beyond the range of the 3D.",
    ),
    (
        "3D indisponible pour une lame de microscopie.",
        "3D is not available for a microscopy slide.",
    ),
    (
        "3D indisponible pour une série de repérage (LOCALIZER).",
        "3D is not available for a localizer series (LOCALIZER).",
    ),
    ("3D indisponible : {e}", "3D unavailable: {e}"),
    (
        "mémoire graphique insuffisante",
        "not enough graphics memory",
    ),
    (
        "volume trop grand pour la carte graphique",
        "volume too large for the graphics card",
    ),
    ("{n} coupes CT illisibles", "{n} unreadable CT slices"),
    ("{n} coupes illisibles", "{n} unreadable slices"),
    ("Ouvrir la 3D", "Open the 3D"),
    ("3D", "3D"),
    ("MPR + 3D", "MPR + 3D"),
    (
        "Axial, coronal, sagittal et 3D, liés par le réticule",
        "Axial, coronal, sagittal and 3D, linked by the crosshair",
    ),
    ("2D", "2D"),
    (
        "Revenir aux coupes 2D de la série",
        "Back to the series' 2D slices",
    ),
    (
        "3D : aucune série dans le viewport actif.",
        "3D: no series in the active viewport.",
    ),
    (
        "3D : aucune CT dans le repère de la TEP.",
        "3D: no CT in the frame of reference of the PET.",
    ),
    ("Os", "Bone"),
    ("Peau", "Skin"),
    ("Tissus mous", "Soft tissue"),
    ("Muscles et os", "Muscle and bone"),
    ("Angiographie", "Angiography"),
    ("Poumon", "Lung"),
    ("IRM volume", "MR volume"),
    ("IRM surface", "MR surface"),
    ("IRM hypersignaux", "MR hyperintensities"),
    (
        "Volume réduit : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm",
        "Reduced volume: {c} × {r} × {s}, voxels of {x} × {y} × {z} mm",
    ),
    ("Vue antérieure", "Anterior view"),
    ("Vue postérieure", "Posterior view"),
    ("Vue droite", "Right view"),
    ("Vue gauche", "Left view"),
    ("Vue de la tête", "View from the head"),
    ("Vue des pieds", "View from the feet"),
    ("Préréglage de rendu", "Rendering preset"),
    ("Vues standard", "Standard views"),
    ("Mode", "Mode"),
    ("Composite", "Composite"),
    ("Décalage", "Shift"),
    (
        "Décalage : seuil d'atténuation (HU)",
        "Shift: attenuation threshold (HU)",
    ),
    ("Fenêtre en mm d'eau", "Window in mm of water"),
    ("Ombrage", "Shading"),
    ("Qualité", "Quality"),
    ("Rapide", "Fast"),
    ("Normale", "Normal"),
    ("Fine", "Fine"),
    ("Rognage", "Crop"),
    ("Minimum", "Minimum"),
    ("Réinitialiser la vue", "Reset the view"),
    ("Réinitialiser les réglages", "Reset the settings"),
    ("Préparation de la 3D… {p} %", "Preparing the 3D… {p} %"),
    ("Chargement du volume…", "Loading the volume…"),
    ("Chargement en cours…", "Loading…"),
    ("SUVmoy", "SUVmean"),
    ("Max / moy.", "Max / mean"),
    (
        "SUVmoy × volume (TLG pour le FDG)",
        "SUVmean × volume (TLG for FDG)",
    ),
    ("Activité lésionnelle totale", "Total lesion activity"),
    ("Activité", "Activity"),
    (
        "Part de l'activité injectée",
        "Share of the injected activity",
    ),
    ("Dose absorbée estimée", "Estimated absorbed dose"),
    ("{n} (détecté)", "{n} (detected)"),
    ("Non reconnu", "Not recognised"),
    ("Demi-vie physique", "Physical half-life"),
    ("Injection → série", "Injection → series"),
    ("Demi-vie effective", "Effective half-life"),
    (
        "Par défaut pour {tracer} : {h} h (rétention lésionnelle typique).",
        "Default for {tracer}: {h} h (typical lesion retention).",
    ),
    (
        "Par défaut pour {tracer} : aucune élimination biologique (piégeage).",
        "Default for {tracer}: no biological clearance (trapping).",
    ),
    (
        "Traceur non reconnu : aucune élimination biologique par défaut.",
        "Tracer not recognised: no biological clearance by default.",
    ),
    (
        "Pas d'estimation de dose : images en {u}, il faut des Bq/ml.",
        "No dose estimate: images in {u}, Bq/ml are needed.",
    ),
    (
        "Pas d'estimation de dose : heure d'injection inconnue.",
        "No dose estimate: injection time unknown.",
    ),
    (
        "Pas d'estimation de dose : radionucléide non reconnu, choisissez-le.",
        "No dose estimate: radionuclide not recognised, choose it.",
    ),
    ("Estimation de la dose absorbée", "Absorbed dose estimate"),
    ("Radionucléide", "Radionuclide"),
    ("Demi-vie biologique (h)", "Biological half-life (h)"),
    (
        "Revenir à la valeur par défaut",
        "Back to the default value",
    ),
    ("Défaut", "Default"),
    ("Masse volumique (g/ml)", "Density (g/ml)"),
    (
        "Estimation indicative, pas pour un usage clinique : fixation croissant linéairement de l'injection au début de la série, puis décroissance mono-exponentielle (demi-vie effective), énergie des émissions non pénétrantes déposée sur place (ni photons ni irradiation croisée), masse = volume × masse volumique.",
        "Indicative estimate, not for clinical use: uptake rising linearly from the injection to the start of the series, then mono-exponential clearance (effective half-life), energy of the non-penetrating emissions deposited locally (neither photons nor cross-irradiation), mass = volume × density.",
    ),
    (
        "Valeurs en attente : images de la TEP en cours de chargement…",
        "Values pending: PET images loading…",
    ),
    (
        "Activité dans les segments (TEP)",
        "Activity in the segments (PET)",
    ),
    ("Calcul en cours…", "Computing…"),
    ("Chargement et calcul en cours…", "Loading and computing…"),
    (
        "Chargement du volume : {n} / {total} images",
        "Loading the volume: {n} / {total} images",
    ),
    (
        "TEP : chargement {n} / {total} images",
        "PET: loading {n} / {total} images",
    ),
    ("Préparation de la TEP… {p} %", "Preparing the PET… {p} %"),
    (
        "TEP réduite : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm ; SUV max moyenné",
        "Reduced PET: {c} × {r} × {s}, voxels of {x} × {y} × {z} mm; SUVmax averaged",
    ),
    ("Surfaces réduites : {list}", "Reduced surfaces: {list}"),
    (
        "{names} en voxels de {x} × {y} × {z} mm",
        "{names} in voxels of {x} × {y} × {z} mm",
    ),
    ("{first} ; {next}", "{first}; {next}"),
    ("Rendu 3D", "3D rendering"),
    ("Rendu", "Rendering"),
    ("MIP", "MIP"),
    ("Volume", "Volume"),
    ("Seuil des foyers", "Foci threshold"),
    ("Seuil par défaut", "Default threshold"),
    ("Par défaut", "Default"),
    (
        "Double-clic : foyer au-dessus du seuil, sinon la CT.",
        "Double-click: the focus above the threshold, else the CT.",
    ),
    (
        "Double-clic : foyer au-dessus du seuil, sinon l'IRM.",
        "Double-click: the focus above the threshold, else the MR.",
    ),
    (
        "SUV indisponible : seuil par défaut à {p} % de la fenêtre ({u}).",
        "SUV unavailable: default threshold at {p} % of the window ({u}).",
    ),
    (
        "Le rognage s'applique aussi à la TEP.",
        "Cropping applies to the PET too.",
    ),
    (
        "Une seule carte en 3D : la dose est retirée (onglet « Dose » pour la montrer à la place de la TEP).",
        "One map in 3D: the dose is removed (the “Dose” tab shows it instead of the PET).",
    ),
    (
        "1 objet non montré en 3D (16 au plus)",
        "1 object not shown in 3D (16 at most)",
    ),
    (
        "1 objet non montré en 3D (16 au plus, dont 4 pour la couche éditée)",
        "1 object not shown in 3D (16 at most, 4 of them for the edited layer)",
    ),
    (
        "{n} objets non montrés en 3D (16 au plus)",
        "{n} objects not shown in 3D (16 at most)",
    ),
    (
        "{n} objets non montrés en 3D (16 au plus, dont 4 pour la couche éditée)",
        "{n} objects not shown in 3D (16 at most, 4 of them for the edited layer)",
    ),
    ("Surfaces : préparation {p} %", "Surfaces: preparing {p} %"),
    (
        "Préparation des surfaces… {p} %",
        "Preparing the surfaces… {p} %",
    ),
    ("Surfaces indisponibles : {e}", "Surfaces unavailable: {e}"),
    ("Pointé : {name}", "Picked: {name}"),
    ("Surfaces", "Surfaces"),
    ("Afficher les surfaces", "Show the surfaces"),
    ("Opacité des surfaces", "Surface opacity"),
    (
        "EXTERNAL : quart de l'opacité",
        "EXTERNAL: a quarter of the opacity",
    ),
    ("non montrée (16 au plus)", "not shown (16 at most)"),
    ("1 plan oblique non montré", "1 oblique plane not shown"),
    (
        "{n} plans obliques non montrés",
        "{n} oblique planes not shown",
    ),
    (
        "Aucune surface : chargez un RTSTRUCT ou une SEG de cette CT.",
        "No surface: load an RTSTRUCT or a SEG of this CT.",
    ),
    (
        "Aucune surface : chargez un RTSTRUCT ou une SEG de cette IRM.",
        "No surface: load an RTSTRUCT or a SEG of this MR.",
    ),
    (
        "Double-clic : surface d'entrée d'une structure ou d'un segment, sinon la CT.",
        "Double-click: the entry surface of a structure or a segment, else the CT.",
    ),
    (
        "Double-clic : surface d'entrée d'une structure ou d'un segment, sinon l'IRM.",
        "Double-click: the entry surface of a structure or a segment, else the MR.",
    ),
    (
        "Le rognage s'applique aussi aux surfaces.",
        "Cropping applies to the surfaces too.",
    ),
    (
        "Le rognage s'applique aussi à la TEP et aux surfaces.",
        "Cropping applies to the PET and the surfaces too.",
    ),
    (
        "Non montrée en 3D (16 objets au plus)",
        "Not shown in 3D (16 objects at most)",
    ),
    (
        "Non montré en 3D (16 objets au plus)",
        "Not shown in 3D (16 objects at most)",
    ),
    (
        "Le rognage s'applique aussi à la dose.",
        "Cropping applies to the dose too.",
    ),
    (
        "Le rognage s'applique aussi à la dose et aux surfaces.",
        "Cropping applies to the dose and the surfaces too.",
    ),
    (
        "1 niveau non montré en 3D (8 au plus)",
        "1 level not shown in 3D (8 at most)",
    ),
    (
        "{n} niveaux non montrés en 3D (8 au plus)",
        "{n} levels not shown in 3D (8 at most)",
    ),
    (
        "Dose réduite : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm ; maximum moyenné",
        "Reduced dose: {c} × {r} × {s}, voxels of {x} × {y} × {z} mm; maximum averaged",
    ),
    (
        "Dose : chargement {n} / {total} images",
        "Dose: loading {n} / {total} images",
    ),
    ("Préparation de la dose… {p} %", "Preparing the dose… {p} %"),
    ("Lavis (MIP)", "Wash (MIP)"),
    ("Isosurfaces", "Isosurfaces"),
    (
        "Une seule carte en 3D : la TEP est retirée (onglet « TEP » pour la montrer à la place de la dose).",
        "One map in 3D: the PET is removed (the “PET” tab shows it instead of the dose).",
    ),
    (
        "3D : aucune CT dans le repère de la dose.",
        "3D: no CT in the frame of reference of the dose.",
    ),
    (
        "Choisir une TEP remplace la dose (une seule carte en 3D).",
        "Choosing a PET replaces the dose (one map in 3D).",
    ),
    // Reading draft (BF-19)
    (
        "Brouillon du {date} à {heure} : {n} couche(s), {m} mesure(s)",
        "Draft of {date} at {heure}: {n} layer(s), {m} measurement(s)",
    ),
    (
        " — non enregistré sur le PACS, gardé dans ce navigateur.",
        " — not stored on the PACS, kept in this browser.",
    ),
    (
        "Remettre les segmentations, les mesures et les images clés de ce brouillon",
        "Bring back the segmentations, measurements and key images of this draft",
    ),
    (
        "Brouillon du {date} à {heure} : {n} couche(s), {m} mesure(s), {k} image(s) clé(s)",
        "Draft of {date} at {heure}: {n} layer(s), {m} measurement(s), {k} key image(s)",
    ),
    ("Reprendre", "Restore"),
    (
        "Effacer ce brouillon de ce navigateur",
        "Delete this draft from this browser",
    ),
    ("Ignorer", "Ignore"),
    (
        "{n} couche(s) du brouillon écartée(s) : la série n'a plus les mêmes images.",
        "{n} layer(s) of the draft left out: the series no longer has the same images.",
    ),
    (
        "{n} couche(s) du brouillon illisible(s), écartée(s).",
        "{n} unreadable layer(s) of the draft left out.",
    ),
    (
        "Brouillon non enregistré dans ce navigateur ({e}) : enregistrer le travail sur le PACS avant de fermer l'onglet.",
        "Draft not saved in this browser ({e}): store the work on the PACS before closing the tab.",
    ),
    ("brouillon impossible à écrire", "draft cannot be written"),
    (
        "Travail non enregistré sur le PACS",
        "Work not stored on the PACS",
    ),
    (
        "Valeurs en attente : {n} coupe(s) à décoder avant d'écrire le rapport…",
        "Values pending: {n} slice(s) to decode before the report is written…",
    ),
    (
        "Valeurs en attente : {n} coupe(s) des segments caractérisés non décodée(s), rapport non écrit ; réessayer une fois les images chargées.",
        "Values pending: {n} slice(s) of the characterised segments not decoded, report not written; try again once the images are loaded.",
    ),
    (
        "Des segmentations, mesures, images clés ou zones ne sont pas enregistrées sur le PACS : quitter la visionneuse quand même ?",
        "Segmentations, measurements, key images or zones are not stored on the PACS: leave the viewer anyway?",
    ),
    // Key images (BF-26)
    ("moyenne", "mean"),
    (
        "image centrale d'une épaisseur {mode} de {mm} mm",
        "central image of a {mode} slab of {mm} mm",
    ),
    ("Image d'intérêt", "Of interest"),
    ("Pour le compte rendu", "For the report"),
    ("Pour l'enseignement", "For teaching"),
    ("Pour la RCP", "For the tumour board"),
    ("Pour la chirurgie", "For surgery"),
    ("Pour le traitement", "For therapy"),
    ("Pour la recherche", "For research"),
    ("Pour le correspondant", "For the referring physician"),
    ("Meilleure de la série", "Best in the series"),
    (
        "Image clé : aucune image affichée.",
        "Key image: no image shown.",
    ),
    (
        "Image reconstruite : marquez une coupe native.",
        "Reconstructed image: mark a native slice.",
    ),
    (
        "Image clé indisponible sur une lame entière.",
        "No key image on a whole slide.",
    ),
    (
        "Vue 3D : marquez une coupe native.",
        "3D view: mark a native slice.",
    ),
    (
        "Image clé : aucune image dans un rapport ou un document.",
        "Key image: no image in a report or a document.",
    ),
    ("Image clé : {titles}", "Key image: {titles}"),
    ("Image clé", "Key image"),
    ("hors de l'étude", "outside the study"),
    ("introuvable", "not found"),
    ("image source introuvable", "source image not found"),
    ("coupe {i}/{n}", "slice {i}/{n}"),
    ("frame {f}", "frame {f}"),
    ("(série sans description)", "(series without description)"),
    ("rejet", "rejection"),
    (
        "état de présentation absent de l'étude",
        "presentation state missing from the study",
    ),
    (
        "Montrée avec un état de présentation",
        "Shown with a presentation state",
    ),
    ("Afficher l'image", "Show the image"),
    ("Titre de l'image clé", "Title of the key image"),
    ("Images clés ({n})", "Key images ({n})"),
    ("Images clés", "Key images"),
    ("Titre pour K", "Title for K"),
    ("Description (facultative)", "Description (optional)"),
    (
        "Aucune image clé : K marque l'image affichée.",
        "No key image: K marks the shown image.",
    ),
    (
        "Enregistre les images clés sur le PACS (DICOM KOS, un document par titre)",
        "Stores the key images on the PACS (DICOM KOS, one document per title)",
    ),
    ("Enregistrer les images clés", "Store the key images"),
    (
        "Toutes les images clés sont enregistrées sur le PACS",
        "All key images are stored on the PACS",
    ),
    (
        "Télécharge les mêmes documents KOS, un fichier .dcm par titre",
        "Downloads the same KOS documents, one .dcm file per title",
    ),
    (
        "Image absente de la série.",
        "Image missing from the series.",
    ),
    (
        "Aucune image clé à enregistrer{note}.",
        "No key image to store{note}.",
    ),
    (
        "Échec : images clés refusées par le PACS (code {n}).",
        "Failed: key images refused by the PACS (code {n}).",
    ),
    (
        "{n} image(s) clé(s) enregistrée(s) en {d} document(s) KOS{note}.",
        "{n} key image(s) stored in {d} KOS document(s){note}.",
    ),
    ("{n} déjà dans la liste", "{n} already in the list"),
    (
        "{n} hors de l'étude ou introuvable(s)",
        "{n} outside the study or not found",
    ),
    (
        "{n} référence(s) non listée(s) (manifeste ou objets autres que des images)",
        "{n} reference(s) not listed (manifest or objects other than images)",
    ),
    (
        "{n} instance(s) illisible(s) ({e})",
        "{n} unreadable instance(s) ({e})",
    ),
    (
        "{n} image(s) clé(s) lue(s) dans {d} document(s) KOS{note}.",
        "{n} key image(s) read from {d} KOS document(s){note}.",
    ),
    (
        "{n} image(s) d'un titre hors CID 7010 non écrite(s)",
        "{n} image(s) with a title outside CID 7010 not written",
    ),
    (
        "{n} image(s) d'un titre de rejet non réécrite(s)",
        "{n} image(s) with a rejection title not written again",
    ),
    (
        "{n} image(s) hors de l'étude ou introuvable(s) non écrite(s)",
        "{n} image(s) outside the study or not found not written",
    ),
    (
        "aucune image de l'étude n'a pu être lue",
        "no image of the study could be read",
    ),
    ("série KO vide", "empty KO series"),
    ("visionneuse fermée", "viewer closed"),
    (
        "Images clés : glisser vers un viewport ou double-cliquer pour les lire dans l'onglet « Mesures »",
        "Key images: drag to a viewport or double-click to read them into the « Measurements » tab",
    ),
    // Waveforms (BF-13)
    ("Fréquence ventriculaire", "Ventricular rate"),
    ("Fréquence auriculaire", "Atrial rate"),
    ("Fréquence cardiaque", "Heart rate"),
    ("Intervalle PR", "PR interval"),
    ("Durée du QRS", "QRS duration"),
    ("Intervalle QT", "QT interval"),
    ("Intervalle QTc", "QTc interval"),
    ("Intervalle QTc (Bazett)", "QTc interval (Bazett)"),
    ("Intervalle QTc (Fridericia)", "QTc interval (Fridericia)"),
    ("Intervalle QTc (Hodges)", "QTc interval (Hodges)"),
    ("Intervalle QTc (Framingham)", "QTc interval (Framingham)"),
    ("Intervalle RR", "RR interval"),
    ("Intervalle PP", "PP interval"),
    ("Axe de P", "P axis"),
    ("Axe du QRS", "QRS axis"),
    ("Axe de T", "T axis"),
    ("série de courbes vide", "empty waveform series"),
    ("Canal {n}", "Channel {n}"),
    (
        "classe {uid} hors des classes de courbes : lue pour sa séquence de courbes",
        "class {uid} is not a waveform class: read for its waveform sequence",
    ),
    (
        "courbe {g} : valeur de remplissage {v} ignorée (de vrais échantillons la prennent)",
        "waveform {g}: padding value {v} ignored (real samples take it)",
    ),
    (
        "courbe {g} : valeur de remplissage illisible, ignorée",
        "waveform {g}: unreadable padding value, ignored",
    ),
    (
        "courbe {g} : canaux sans définition (ni libellé ni unité)",
        "waveform {g}: channels without definition (no label, no unit)",
    ),
    (
        "courbe {g} : {d} définitions pour {c} canaux",
        "waveform {g}: {d} definitions for {c} channels",
    ),
    (
        "courbe {g}, canal {c} : sans sensibilité, valeurs brutes",
        "waveform {g}, channel {c}: no sensitivity, raw values",
    ),
    (
        "courbe {g}, canal {c} : unité hors UCUM",
        "waveform {g}, channel {c}: unit outside UCUM",
    ),
    (
        "courbe {g}, canal {c} : unité qui n'est pas une tension, tracée sans échelle en mV",
        "waveform {g}, channel {c}: unit that is not a voltage, drawn without a mV scale",
    ),
    (
        "courbe {g} : {b} octets de données en trop, ignorés",
        "waveform {g}: {b} bytes of data too many, ignored",
    ),
    (
        "{n} annotations vides ignorées",
        "{n} empty annotations ignored",
    ),
    ("Remarques de lecture ({n})", "Reading notes ({n})"),
    ("ECG", "ECG"),
    ("Audio", "Audio"),
    ("Courbes", "Waveforms"),
    ("Instance de la courbe", "Waveform instance"),
    (
        "Enregistrer les échantillons de la courbe affichée (CSV)",
        "Save the samples of the waveform shown (CSV)",
    ),
    ("Courbe illisible : {e}", "Unreadable waveform: {e}"),
    ("Chargement de la courbe…", "Loading the waveform…"),
    ("Gain du canal", "Channel gain"),
    ("{n} canal(aux)", "{n} channel(s)"),
    (
        "Enregistrer le son affiché (WAV 16 bits)",
        "Save the sound shown (16-bit WAV)",
    ),
    (
        "Lecture impossible : fréquence d'échantillonnage de {hz} Hz, hors des 3 000 à 768 000 Hz que le navigateur lit",
        "Cannot play: sampling rate of {hz} Hz, outside the 3,000 to 768,000 Hz the browser plays",
    ),
    (
        "Lecture impossible : aucun échantillon",
        "Cannot play: no sample",
    ),
    (
        "Lecture impossible : {n} canaux, plus que les 32 que le navigateur est sûr de lire",
        "Cannot play: {n} channels, more than the 32 the browser is sure to play",
    ),
    (
        "A-law G.711 lu selon PS3.3 C.10.9.1.5, sans inversion des bits pairs",
        "G.711 A-law read per PS3.3 C.10.9.1.5, without even-bit inversion",
    ),
    (
        "La norme DICOM stocke l'A-law sans l'inversion des bits pairs de la transmission téléphonique ; un appareil qui écrirait l'octet de la ligne téléphonique sonnerait brouillé, et aucun fichier réel ne permet de le vérifier",
        "DICOM stores A-law without the even-bit inversion of telephone transmission; a device writing the telephone line's byte would sound garbled, and no real file allows checking it",
    ),
    (
        "μ-law G.711 lu selon PS3.3 C.10.9.1.5",
        "G.711 μ-law read per PS3.3 C.10.9.1.5",
    ),
    (
        "Le μ-law n'a pas d'inversion alternée des bits : le code DICOM est celui du tableau 2 de G.711",
        "μ-law has no alternate bit inversion: the DICOM code is that of table 2 of G.711",
    ),
    (
        "Le navigateur n'a pas pu lire le son : {e}",
        "The browser could not play the sound: {e}",
    ),
    ("Pause (Espace)", "Pause (Space)"),
    ("Lecture (Espace)", "Play (Space)"),
    ("Pause", "Pause"),
    ("Lecture", "Play"),
    ("Volume sonore", "Volume"),
    (
        "Cliquer pour se placer ; Espace : lecture ou pause ; ← / → : 1 s, Maj : 5 s",
        "Click to seek; Space: play or pause; ← / →: 1 s, Shift: 5 s",
    ),
    (
        "Compas : glisser sur un canal mesure le temps et l'amplitude",
        "Calipers: drag on a channel to measure time and amplitude",
    ),
    ("Compas", "Calipers"),
    ("Effacer les compas", "Clear the calipers"),
    ("Supprimer le compas", "Remove the caliper"),
    ("Battement médian", "Median beat"),
    ("Rythme", "Rhythm"),
    ("passe-haut {f} Hz", "high-pass {f} Hz"),
    ("passe-bas {f} Hz", "low-pass {f} Hz"),
    ("coupe-bande {f} Hz", "notch {f} Hz"),
    ("filtres : ", "filters: "),
    ("Disposition des dérivations", "Lead layout"),
    (
        "Dérivation de la bande de rythme",
        "Lead of the rhythm strip",
    ),
    ("Vitesse du papier", "Paper speed"),
    ("Gain", "Gain"),
    (
        "Le millimètre affiché est nominal (96 pixels CSS par pouce) multiplié par le zoom : la taille réelle de l'écran n'est pas connue",
        "The millimetre shown is nominal (96 CSS pixels per inch) times the zoom: the real size of the screen is not known",
    ),
    ("Ajuster", "Fit"),
    ("Millimètre nominal (100 %)", "Nominal millimetre (100 %)"),
    (
        "Compas : glisser sur un tracé mesure l'intervalle, la fréquence et l'amplitude",
        "Calipers: drag on a tracing to measure the interval, the rate and the amplitude",
    ),
    (
        "Les douze dérivations standard ne sont pas toutes là : un canal par rangée",
        "The twelve standard leads are not all there: one channel per row",
    ),
    ("Mesures de l'appareil", "Device measurements"),
    (
        "Texte de l'appareil, non validé",
        "Device text, not validated",
    ),
    ("tous les canaux", "all channels"),
    ("Repères de l'appareil", "Device marks"),
    (
        "Le tracé est celui du fichier : la visionneuse ne le filtre pas",
        "The tracing is the file's: the viewer does not filter it",
    ),
    (
        "les courbes se décodent dans un worker, indisponible ici",
        "waveforms are decoded in a worker, unavailable here",
    ),
    (
        "le module des courbes et vidéos ne se charge pas",
        "the waveform and video module does not load",
    ),
    ("courbe indisponible", "waveform unavailable"),
    ("Chargement de la vidéo…", "Loading the video…"),
    (
        "le décodage de la courbe s'est interrompu (mémoire insuffisante ?)",
        "decoding the waveform stopped (not enough memory?)",
    ),
    // Video (BF-13)
    (
        "MPR indisponible pour une vidéo.",
        "MPR unavailable for a video.",
    ),
    (
        "Lire la vidéo de cette série, mise à part de ses images",
        "Play the video of this series, set apart from its images",
    ),
    ("Vidéo", "Video"),
    ("vidéo", "video"),
    ("1 vidéo à part", "1 video apart"),
    (
        "Une vidéo est mise à part : la pile ne montre que les images fixes de la série",
        "A video is set apart: the stack shows only the still images of the series",
    ),
    ("VIDÉO", "VIDEO"),
    ("{n} vidéos à part", "{n} videos apart"),
    (
        "{n} vidéos sont mises à part : la pile ne montre que les images fixes de la série",
        "{n} videos are set apart: the stack shows only the still images of the series",
    ),
    (
        "Image clé indisponible sur une vidéo.",
        "No key image on a video.",
    ),
    (
        "Cadence inconnue : 25 images par seconde supposées",
        "Unknown frame rate: 25 frames per second assumed",
    ),
    (
        "Vidéo stéréo : vue de base seule",
        "Stereo video: base view only",
    ),
    (
        "Vidéo 3D empaquetée : affichée telle que décodée",
        "Frame-packed 3D video: shown as decoded",
    ),
    ("Position dans la vidéo", "Position in the video"),
    ("Vitesse de lecture ([ et ])", "Playback speed ([ and ])"),
    ("Lecture en boucle", "Loop"),
    ("Instance de la vidéo", "Video instance"),
    (
        "Enregistrer la vidéo sur cet ordinateur",
        "Save the video on this computer",
    ),
    ("Chargement de la série…", "Loading the series…"),
    (
        "La vidéo peut être téléchargée et lue par un autre logiciel.",
        "The video can be downloaded and played by another program.",
    ),
    (
        "{n} piste(s) non vidéo non lue(s)",
        "{n} non-video track(s) not read",
    ),
    (
        "Son non lu : {n} piste(s) audio ignorée(s)",
        "Sound not played: {n} audio track(s) ignored",
    ),
    (
        "Son non lu : {a} piste(s) audio et {n} autre(s) ignorée(s)",
        "Sound not played: {a} audio track(s) and {n} other(s) ignored",
    ),
    (
        "Le fichier annonce {declared} images, le flux en a {indexed} : le flux fait foi",
        "The file announces {declared} frames, the stream has {indexed}: the stream prevails",
    ),
    (
        "Flux tronqué : {n} images complètes",
        "Truncated stream: {n} complete frames",
    ),
    (
        "La syntaxe de transfert annonce {syntax}, le flux est en {stream}",
        "The transfer syntax announces {syntax}, the stream is {stream}",
    ),
    (
        "{n} image(s) avant la première image clé ignorée(s)",
        "{n} frame(s) before the first key frame ignored",
    ),
    (
        "{n} image(s) sans horodatage : ordre du flux",
        "{n} frame(s) without timestamp: stream order",
    ),
    ("Image {i} / {n}", "Frame {i} / {n}"),
    ("Vidéo {n}", "Video {n}"),
    (
        "Téléchargement de la vidéo : {n} / {total} Mo",
        "Downloading the video: {n} / {total} MB",
    ),
    (
        "Téléchargement de la vidéo : {n} Mo",
        "Downloading the video: {n} MB",
    ),
    ("Erreur du décodeur vidéo : {e}", "Video decoder error: {e}"),
    ("Vidéo illisible : {e}", "Unreadable video: {e}"),
    (
        "Ce navigateur n'a pas WebCodecs : la vidéo ne peut pas être lue ici",
        "This browser has no WebCodecs: the video cannot be played here",
    ),
    (
        "Ce navigateur ne décode pas la vidéo {codec} ({string})",
        "This browser does not decode {codec} video ({string})",
    ),
    ("Vidéo introuvable : {e}", "Video not found: {e}"),
    ("Première image (Origine)", "First frame (Home)"),
    ("Image précédente (←)", "Previous frame (←)"),
    ("Image suivante (→)", "Next frame (→)"),
    ("Dernière image (Fin)", "Last frame (End)"),
    ("Ajuster (R)", "Fit (R)"),
    ("image illisible", "unreadable frame"),
    (
        "le décodage MPEG-2 s'est arrêté (flux corrompu ou mémoire insuffisante) ; image {n} gardée",
        "MPEG-2 decoding stopped (corrupt stream or out of memory); frame {n} kept",
    ),
    (
        "{n} tranche(s) corrompue(s) masquée(s) en noir",
        "{n} corrupt slice(s) concealed in black",
    ),
    ("Vidéo MPEG-2 non lue : {e}", "MPEG-2 video not played: {e}"),
    // Exports and drafts per study (BF-06)
    ("courant", "current"),
    ("antérieur du {date}", "prior from {date}"),
    ("autre examen du {date}", "other study from {date}"),
    ("autre examen", "other study"),
    ("{study} ({detail})", "{study} ({detail})"),
    ("{study} : {e}", "{study}: {e}"),
    ("Échec pour {failed}", "Failed for {failed}"),
    (
        "Enregistré : {ok}. Échec pour {failed}",
        "Stored: {ok}. Failed for {failed}",
    ),
    (
        "{n} couche(s), {m} mesure(s)",
        "{n} layer(s), {m} measurement(s)",
    ),
    (
        "{n} couche(s), {m} mesure(s), {k} image(s) clé(s)",
        "{n} layer(s), {m} measurement(s), {k} key image(s)",
    ),
    ("{study} : {counts}", "{study}: {counts}"),
    (
        "Brouillons du {date} à {heure} : {list}",
        "Drafts of {date} at {heure}: {list}",
    ),
    ("hors des examens ouverts", "outside the open studies"),
    ("Hors des examens ouverts", "Outside the open studies"),
    ("{n} mesure(s)", "{n} measurement(s)"),
    (
        "{n} rapports enregistrés : {list}{note}.",
        "{n} reports stored: {list}{note}.",
    ),
    (
        "{n} image(s) clé(s), {d} document(s)",
        "{n} key image(s), {d} document(s)",
    ),
    (
        "Images clés enregistrées dans {n} examens : {list}{note}.",
        "Key images stored in {n} studies: {list}{note}.",
    ),
    ("examen", "study"),
    // Several studies of the address (BF-06 task 5)
    ("Courant", "Current"),
    ("Antérieur · {date}", "Prior · {date}"),
    ("Autre examen · {date}", "Other study · {date}"),
    ("Autre examen", "Other study"),
    ("du {date}", "from {date}"),
    ("sans identifiant", "no ID"),
    (
        "Au plus {max} examens s'ouvrent ensemble : {n} examen(s) de l'adresse ignoré(s).",
        "At most {max} studies open together: {n} study(ies) of the address ignored.",
    ),
    ("Examen introuvable : {uid}.", "Study not found: {uid}."),
    (
        "Examen indisponible : {uid} ({e}).",
        "Study unavailable: {uid} ({e}).",
    ),
    (
        "Examen {study} non ouvert : il est d'un autre patient, {other}, que l'examen courant, {current}.",
        "Study {study} not opened: it belongs to another patient, {other}, than the current study, {current}.",
    ),
    (
        "Examen {study} fermé : ses images sont d'un autre patient, {other}, que l'examen courant, {current}. Ce qui y avait été dessiné est abandonné, ni enregistré ni gardé en brouillon.",
        "Study {study} closed: its images belong to another patient, {other}, than the current study, {current}. What was drawn on it is dropped, neither stored nor kept in a draft.",
    ),
    (
        "Examen {study} non ouvert : sans identifiant patient ({other} ; examen courant : {current}), il ne peut être comparé.",
        "Study {study} not opened: without a patient ID ({other}; current study: {current}), it cannot be compared.",
    ),
    (
        "Examen {study} non ouvert : l'identité du patient n'a pas pu être vérifiée sur ses images ({other} ; examen courant : {current}).",
        "Study {study} not opened: the patient's identity could not be checked on its images ({other}; current study: {current}).",
    ),
    (
        "Même identifiant patient, noms différents : {current} (examen courant) et {other} ({study}). Vérifiez qu'il s'agit du même patient.",
        "Same patient ID, different names: {current} (current study) and {other} ({study}). Check that this is the same patient.",
    ),
    ("Masquer cet avis", "Dismiss this notice"),
    (
        "Déplier les séries de cet examen",
        "Show this study's series",
    ),
    (
        "Replier les séries de cet examen",
        "Hide this study's series",
    ),
    ("{n} série(s)", "{n} series"),
    // The priors panel (BF-06 task 6)
    ("Examens antérieurs", "Prior studies"),
    ("Déplier les examens antérieurs", "Show the prior studies"),
    ("Replier les examens antérieurs", "Hide the prior studies"),
    (
        "Patient sans identifiant : comparaison impossible",
        "Patient without an ID: no comparison possible",
    ),
    ("Recherche impossible : {e}", "Search failed: {e}"),
    ("Aucun autre examen", "No other study"),
    (
        "Plus de {n} examens : seuls {n} sont listés.",
        "More than {n} studies: only {n} are listed.",
    ),
    ("Examen courant", "Current study"),
    ("Sans date", "Undated"),
    ("Ouvrir à côté", "Open beside"),
    ("Ouverture…", "Opening…"),
    (
        "Au plus {max} examens ouverts ensemble",
        "At most {max} studies open together",
    ),
    ("examen courant absent", "no current study"),
    (
        "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Son brouillon reste dans ce navigateur, sans les zones.",
        "Segmentations, measurements, key images or zones of the study {study} are not stored on the PACS: close it anyway? Its draft stays in this browser, without the zones.",
    ),
    (
        "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Elles seront perdues.",
        "Segmentations, measurements, key images or zones of the study {study} are not stored on the PACS: close it anyway? They will be lost.",
    ),
    (
        "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Elles seront perdues ; son brouillon proposé, non repris, reste dans ce navigateur.",
        "Segmentations, measurements, key images or zones of the study {study} are not stored on the PACS: close it anyway? They will be lost; its offered draft, not resumed, stays in this browser.",
    ),
    (
        "examen fermé dans la visionneuse : rien n'y est enregistré",
        "study closed in the viewer: nothing is stored in it",
    ),
    // Comparison and linked slices (BF-06 task 7)
    ("Lié · décalage {mm} mm", "Linked · offset {mm} mm"),
    (
        "Repères différents : utilisez « Synchroniser ici »",
        "Different frames of reference: use “Sync here”",
    ),
    (
        "Aucune case visible d'un autre examen, parallèle et sans repère commun, à lier à la case active",
        "No visible cell of another study, parallel and without a common frame of reference, to link with the active cell",
    ),
    (
        "Ouvrez un examen antérieur pour comparer",
        "Open a prior study to compare",
    ),
    (
        "Aucune série d'images dans la case active",
        "No image series in the active cell",
    ),
    (
        "Aucune série correspondante dans l'examen {study} : glissez-en une ici",
        "No matching series in the study {study}: drop one here",
    ),
    ("base : autre examen", "base: other study"),
    ("Comparer", "Compare"),
    (
        "Côte à côte : la série active et la série correspondante d'un autre examen ouvert, coupes synchronisées",
        "Side by side: the active series and the matching series of another open study, slices synchronised",
    ),
    ("Examen comparé", "Study compared"),
    ("Synchroniser ici", "Sync here"),
    ("Synchroniser ici, ou délier", "Sync here, or unlink"),
    (
        "Choisir l'onglet (molette : suivant, précédent)",
        "Choose the tab (wheel: next, previous)",
    ),
    ("Délier", "Unlink"),
    (
        "Rompt les liens de la case active",
        "Breaks the links of the active cell",
    ),
    (
        "La case active n'est liée à aucune autre",
        "The active cell is linked to no other",
    ),
    ("valeur invalide", "invalid value"),
    ("modalité invalide", "invalid modality"),
    ("modalité sans fenêtre", "modality without a window"),
    ("fenêtre invalide", "invalid window"),
    ("outil inconnu", "unknown tool"),
    (
        "outil non admis à l'ouverture",
        "tool not allowed at opening",
    ),
    ("opacité hors de [0, 1]", "opacity outside [0, 1]"),
    ("préréglage inconnu", "unknown preset"),
    (
        "préréglage d'une autre modalité",
        "preset of another modality",
    ),
    ("action inconnue", "unknown action"),
    ("plus de deux touches", "more than two keys"),
    ("touche invalide", "invalid key"),
    ("touche réservée", "reserved key"),
    ("touche déjà prise", "key already taken"),
    (
        "Fichier trop gros pour des préférences.",
        "File too large for preferences.",
    ),
    (
        "Ce n'est pas un fichier de préférences OxideViewer.",
        "This is not an OxideViewer preferences file.",
    ),
    (
        "Préférences d'une version plus récente d'OxideViewer.",
        "Preferences from a newer version of OxideViewer.",
    ),
    ("Coupe suivante", "Next slice"),
    ("Coupe précédente", "Previous slice"),
    ("Réinitialiser", "Reset"),
    (
        "Masquer ou montrer les superpositions",
        "Hide or show the overlays",
    ),
    ("TEP seule ou fusionnée", "PET alone or fused"),
    ("Dose : lavis ou isodoses", "Dose: wash or isodoses"),
    ("Tourner les plans MPR de −5°", "Turn the MPR planes by −5°"),
    ("Tourner les plans MPR de +5°", "Turn the MPR planes by +5°"),
    (
        "Supprimer la mesure choisie",
        "Delete the selected measurement",
    ),
    ("Tourner vers la gauche", "Turn left"),
    ("Tourner vers la droite", "Turn right"),
    ("Tourner vers le haut", "Turn up"),
    ("Tourner vers le bas", "Turn down"),
    ("Fenêtrage", "Windowing"),
    ("Espace", "Space"),
    ("Suppr", "Del"),
    ("Début", "Home"),
    ("Fin", "End"),
    ("Page préc.", "Page Up"),
    ("Page suiv.", "Page Down"),
    ("Inser", "Ins"),
    ("Échap", "Esc"),
    ("Entrée", "Enter"),
    ("Maj", "Shift"),
    (
        "Échap ferme les dialogues et abandonne un tracé.",
        "Esc closes dialogs and abandons a trace.",
    ),
    (
        "Entrée ferme un tracé et valide les dialogues.",
        "Enter closes a trace and confirms dialogs.",
    ),
    (
        "Tab passe d'un contrôle à l'autre.",
        "Tab moves between controls.",
    ),
    (
        "? ouvre la liste des raccourcis.",
        "? opens the list of shortcuts.",
    ),
    (
        "Cette touche ne peut pas être lue : essayez-en une autre.",
        "This key cannot be read: try another one.",
    ),
    ("{field} : {reason}", "{field}: {reason}"),
    (
        "Préférences du site ignorées : {why}",
        "Site preferences ignored: {why}",
    ),
    (
        "Préférences du site : 1 réglage ignoré ({list})",
        "Site preferences: 1 setting ignored ({list})",
    ),
    (
        "Préférences du site : {n} réglages ignorés ({list})",
        "Site preferences: {n} settings ignored ({list})",
    ),
    (
        "Ne plus ouvrir les CT dans cette fenêtre",
        "Stop opening CTs in this window",
    ),
    (
        "Ouvrir les CT dans cette fenêtre",
        "Open CTs in this window",
    ),
    ("Préréglage d'ouverture des CT", "Preset CTs open with"),
    (
        "Ouvrir les CT avec ce préréglage",
        "Open CTs with this preset",
    ),
    ("Préréglage d'ouverture des IRM", "Preset MRs open with"),
    (
        "Ouvrir les IRM avec ce préréglage",
        "Open MRs with this preset",
    ),
    ("Masquer les surfaces", "Hide the surfaces"),
    ("Masquer la TEP", "Hide the PET"),
    ("Afficher la TEP", "Show the PET"),
    (
        "Fusionner sur la série anatomique",
        "Fuse onto the anatomical series",
    ),
    ("Masquer la dose", "Hide the dose"),
    ("Afficher la dose", "Show the dose"),
    ("TEP masquée", "PET hidden"),
    ("Dose masquée", "Dose hidden"),
    (
        "Image clé : marquer ou démarquer l'image affichée",
        "Key image: mark or unmark the shown image",
    ),
    ("Ciné en sens inverse", "Cine backwards"),
    ("Rendu volumique 3D", "3D volume rendering"),
    (
        "Lie les coupes affichées de la case active et des cases d'un autre examen sans repère commun : elles se suivent ensuite avec ce décalage",
        "Links the shown slices of the active cell and of the cells of another study without a common frame of reference: they then follow each other with this offset",
    ),
    (
        "La case active montre le rendu 3D de sa série",
        "The active cell shows the 3D rendering of its series",
    ),
    ("Images 2D", "2D images"),
    ("Vidéo, ECG et audio", "Video, ECG and audio"),
    ("Souris et tactile", "Mouse and touch"),
    ("Afficher les raccourcis", "Show the shortcuts"),
    ("Fermer un dialogue, annuler", "Close a dialog, cancel"),
    (
        "segmentation, zones d'une lame",
        "segmentation, zones of a slide",
    ),
    ("Refaire", "Redo"),
    (
        "Annuler la rotation en cours",
        "Cancel the rotation in progress",
    ),
    ("Fermer le tracé", "Close the trace"),
    ("Retirer le dernier sommet", "Remove the last vertex"),
    ("Abandonner le tracé", "Abandon the trace"),
    (
        "Point de contrôle précédent ou suivant",
        "Previous or next control point",
    ),
    (
        "couche d'énergie d'un faisceau d'ions",
        "energy layer of an ion beam",
    ),
    ("Faisceau précédent ou suivant", "Previous or next beam"),
    ("Lecture ou pause", "Play or pause"),
    ("Image précédente", "Previous frame"),
    ("Image suivante", "Next frame"),
    ("Première ou dernière image", "First or last frame"),
    ("Plus lent ou plus rapide", "Slower or faster"),
    ("Ajuster à la case", "Fit to the cell"),
    ("Défiler d'une seconde", "Scroll by one second"),
    ("Défiler d'une page", "Scroll by one page"),
    ("Supprimer le compas choisi", "Delete the selected caliper"),
    ("Désélectionner", "Deselect"),
    ("audio", "audio"),
    ("Changer de coupe", "Change slice"),
    (
        "au doigt : deux doigts glissés verticalement",
        "by touch: two fingers moved vertically",
    ),
    (
        "Faire défiler un seul côté d'un lien",
        "Scroll one side of a link alone",
    ),
    ("examens comparés", "compared studies"),
    ("Fenêtre de la TEP", "PET window"),
    ("outil Fenêtrage", "Windowing tool"),
    (
        "Épaisseur sur les trois plans",
        "Thickness on the three planes",
    ),
    ("menu « Épaisseur »", "« Thickness » menu"),
    (
        "Fermer un polygone ou une polyligne",
        "Close a polygon or a polyline",
    ),
    (
        "Placer la croix sur le point visé",
        "Put the crosshair on the point aimed at",
    ),
    ("Zoomer et déplacer", "Zoom and pan"),
    ("pincer", "pinch"),
    ("Zoomer un PDF", "Zoom a PDF"),
    ("Partout", "Everywhere"),
    ("Navigation", "Navigation"),
    ("Superpositions", "Overlays"),
    ("outil Croix", "Crosshair tool"),
    ("Mesures et images clés", "Measurements and key images"),
    ("Tracé en cours", "Trace in progress"),
    ("polygone, polyligne", "polygon, polyline"),
    ("ECG et audio", "ECG and audio"),
    ("Maj : 1°", "Shift: 1°"),
    ("TEP, dose et surfaces", "PET, dose and surfaces"),
    ("isosurfaces ou MIP", "isosurfaces or MIP"),
    ("TEP et dose", "PET and dose"),
    ("Quitter vers une vue standard", "Leave to a standard view"),
    ("Molette", "Wheel"),
    ("Glisser", "Drag"),
    ("Clic", "Click"),
    ("Double-clic", "Double-click"),
    ("Deux doigts", "Two fingers"),
    ("Double tape", "Double tap"),
    ("Général", "General"),
    ("Affichage", "Display"),
    ("Raccourcis", "Shortcuts"),
    ("Images", "Images"),
    (
        "Préférences rendues aux valeurs par défaut.",
        "Preferences back to the defaults.",
    ),
    (
        "Connectez-vous pour régler vos préférences.",
        "Sign in to set your preferences.",
    ),
    (
        "Ce navigateur n'a pas pu enregistrer vos préférences : elles valent pour cette page seulement.",
        "This browser could not save your preferences: they hold for this page only.",
    ),
    ("Exporter", "Export"),
    ("Importer", "Import"),
    ("Réinitialiser les préférences", "Reset the preferences"),
    (
        "Rendre toutes vos préférences aux valeurs par défaut ? La langue ne change pas.",
        "Set all your preferences back to the defaults? The language does not change.",
    ),
    ("{n} réglage(s) importé(s).", "{n} setting(s) imported."),
    (
        "{n} réglage(s) importé(s) ; écartés : {list}.",
        "{n} setting(s) imported; left out: {list}.",
    ),
    ("Import refusé : {why}", "Import refused: {why}"),
    ("Valeur par défaut du site", "The site's default"),
    ("(site)", "(site)"),
    ("Celle du fichier", "The file's"),
    ("Personnalisée", "Custom"),
    ("Fenêtres d'ouverture", "Opening windows"),
    (
        "La fenêtre où s'ouvrent les images en niveaux de gris de chaque modalité. Un état de présentation et votre propre fenêtrage l'emportent ; R y revient.",
        "The window greyscale images of each modality open in. A presentation state and your own windowing come first; R goes back to it.",
    ),
    ("Ajouter une modalité…", "Add a modality…"),
    ("Outil à l'ouverture", "Tool at opening"),
    ("Synchronisations", "Synchronisations"),
    ("Nouvelles segmentations", "New segmentations"),
    ("IRM", "MR"),
    ("2D et 3D", "2D and 3D"),
    ("Appuyez sur une touche…", "Press a key…"),
    ("Modifier", "Change"),
    (
        "Ces raccourcis servent avec un clavier physique.",
        "These shortcuts work with a physical keyboard.",
    ),
    (
        "Aucune touche par défaut : donnez-en une aux outils que vous prenez souvent.",
        "No key by default: give one to the tools you use often.",
    ),
    ("Touches fixes", "Fixed keys"),
    (
        "Celles des dialogues, des tracés, de la vue du faisceau et des cases vidéo, ECG et audio ne se réassignent pas.",
        "Those of dialogs, traces, the beam's eye view and the video, ECG and audio cells cannot be reassigned.",
    ),
    (
        "« {key} » reprise par « {action} »",
        "“{key}” taken by “{action}”",
    ),
    ("Raccourcis clavier ({key})", "Keyboard shortcuts ({key})"),
    ("Raccourcis clavier", "Keyboard shortcuts"),
    ("Tout", "All"),
    ("case active", "active cell"),
    (
        "Aucun raccourci ne correspond à « {q} ».",
        "No shortcut matches “{q}”.",
    ),
    ("Chercher", "Search"),
    (
        "Chercher une action ou une touche",
        "Search an action or a key",
    ),
    ("Contexte", "Context"),
    ("touche fixe", "fixed key"),
    ("modifiée par vous", "changed by you"),
    ("Modifier les raccourcis…", "Change the shortcuts…"),
    (
        "le module des préférences ne se charge pas",
        "the preferences module does not load",
    ),
    // Refining a segmentation (BF-30)
    ("{name} (affinée)", "{name} (refined)"),
    ("{name} (affinée {n})", "{name} (refined {n})"),
    (
        "{n} segment(s) copié(s) dans « {name} ».",
        "{n} segment(s) copied into “{name}”.",
    ),
    (
        "{n} segment(s) copié(s) dans {k} couches : {names}.",
        "{n} segment(s) copied into {k} layers: {names}.",
    ),
    (
        "Seuil {p} % : copie binaire.",
        "Threshold {p} %: binary copy.",
    ),
    (
        "La source reste affichée en contour pour comparer.",
        "The source stays shown as an outline for comparison.",
    ),
    (
        "La copie est sur la série « {s} » : affichée dans la case pour la modifier.",
        "The copy is on the series “{s}”: shown in the cell to edit it.",
    ),
    (
        "Workflow suivi sur la copie : ses outils s'ouvrent une fois la copie faite",
        "Workflow followed on the copy: its tools open once the copy is made",
    ),
    (
        "{n} segment(s) modifié(s) sur {total}",
        "{n} segment(s) modified out of {total}",
    ),
    (
        "la source a été retirée : rien n'a été créé",
        "the source was removed: nothing was created",
    ),
    (
        "la série ne prend pas de nouvelle segmentation : rien n'a été créé",
        "the series takes no new segmentation: nothing was created",
    ),
    (
        "Annulé : rien n'a été créé.",
        "Cancelled: nothing was created.",
    ),
    ("Affinage impossible : {e}", "Cannot refine: {e}"),
    (
        "{n} segment(s) coché(s) sur {total}",
        "{n} segment(s) checked out of {total}",
    ),
    ("Affiner une segmentation", "Refine a segmentation"),
    (
        "Copie éditable sur la série « {s} » ; la source reste inchangée.",
        "Editable copy on the series “{s}”; the source stays unchanged.",
    ),
    ("Filtrer par nom ou type", "Filter by name or type"),
    ("Tout cocher", "Check all"),
    ("Tout décocher", "Uncheck all"),
    ("Cocher les visibles", "Check the visible ones"),
    ("Seuil (%)", "Threshold (%)"),
    (
        "Source fractionnaire : un voxel est copié si sa fraction atteint le seuil ; la copie est binaire.",
        "Fractional source: a voxel is copied when its fraction reaches the threshold; the copy is binary.",
    ),
    ("Affiner", "Refine"),
    (
        "Par rapport à la source : volume ajouté, volume retiré, Dice",
        "Against the source: volume added, volume removed, Dice",
    ),
    ("modifié", "modified"),
    ("Comparaison en cours…", "Comparing…"),
    (
        "Comparaison indisponible : la source n'est plus affichée (un double-clic sur sa carte la recharge).",
        "Comparison unavailable: the source is no longer shown (a double-click on its card loads it again).",
    ),
    (
        "Comparaison indisponible : source introuvable dans l'étude.",
        "Comparison unavailable: source not found in the study.",
    ),
    (
        "Créer une copie éditable de segments de cette segmentation, pour les corriger",
        "Create an editable copy of segments of this segmentation, to correct them",
    ),
    ("Affiner…", "Refine…"),
    ("Filtrer les segments", "Filter the segments"),
    (
        "Une segmentation se charge : attendre la fin du chargement.",
        "A segmentation is loading: wait until it is loaded.",
    ),
    (
        "Source introuvable dans l'étude pour {n} segmentation(s) affinée(s) : comparaison indisponible.",
        "Source not found in the study for {n} refined segmentation(s): comparison unavailable.",
    ),
    // Refinement tools (BF-30, EF-30.5)
    ("la couche est en lecture seule", "the layer is read only"),
    ("la couche est masquée", "the layer is hidden"),
    ("aucun segment actif", "no active segment"),
    (
        "le segment actif est verrouillé",
        "the active segment is locked",
    ),
    (
        "le segment actif est masqué",
        "the active segment is hidden",
    ),
    ("le segment actif est vide", "the active segment is empty"),
    (
        "le segment actif est verrouillé ou masqué",
        "the active segment is locked or hidden",
    ),
    ("volume négatif ou invalide", "negative or invalid volume"),
    ("rayon hors de 0,1 à 50 mm", "radius outside 0.1 to 50 mm"),
    (
        "la géométrie de la série ne s'y prête pas",
        "the series' geometry does not allow it",
    ),
    ("zone de calcul invalide", "invalid computation box"),
    (
        "la zone de calcul est trop grande ({n} Mi voxels ; {max} Mi au plus)",
        "the computation box is too large ({n} Mi voxels; {max} Mi at most)",
    ),
    (
        "les outils d'affinage s'exécutent dans un worker, indisponible ici",
        "the refinement tools run in a worker, unavailable here",
    ),
    (
        "le calcul s'est interrompu (mémoire insuffisante ?)",
        "the computation stopped (out of memory?)",
    ),
    (
        "résultat du calcul illisible",
        "unreadable computation result",
    ),
    (
        "Résultat abandonné : le segment a changé pendant le calcul.",
        "Result dropped: the segment changed during the computation.",
    ),
    (
        "Rien n'a été changé : le résultat viderait le segment.",
        "Nothing was changed: the result would empty the segment.",
    ),
    (
        "Résultat abandonné : la couche a été retirée.",
        "Result dropped: the layer was removed.",
    ),
    ("Aucun îlot à retirer.", "No island to remove."),
    ("1 îlot retiré ({v} mm³)", "1 island removed ({v} mm³)"),
    (
        "{n} îlots retirés ({v} mm³)",
        "{n} islands removed ({v} mm³)",
    ),
    ("Aucun trou à remplir.", "No hole to fill."),
    ("1 trou rempli ({v} mm³)", "1 hole filled ({v} mm³)"),
    ("{n} trous remplis ({v} mm³)", "{n} holes filled ({v} mm³)"),
    ("Aucun changement.", "No change."),
    (
        "Marge +{r} mm : {v} mm³ ajoutés",
        "Margin +{r} mm: {v} mm³ added",
    ),
    (
        "Marge −{r} mm : {v} mm³ retirés",
        "Margin −{r} mm: {v} mm³ removed",
    ),
    (
        "Lissage {r} mm : +{a} mm³, −{b} mm³",
        "Smoothing {r} mm: +{a} mm³, −{b} mm³",
    ),
    ("Calcul…", "Computing…"),
    ("Affiner le segment actif", "Refine the active segment"),
    ("Îlots à retirer", "Islands to remove"),
    ("Garder le plus grand", "Keep the largest"),
    ("Retirer ceux de moins de…", "Remove those under…"),
    ("Volume (mm³)", "Volume (mm³)"),
    ("Îlots", "Islands"),
    (
        "Garde la plus grande composante du segment actif, ou retire celles de moins du volume donné",
        "Keeps the largest component of the active segment, or removes those under the given volume",
    ),
    ("Trous à remplir", "Holes to fill"),
    ("par coupe", "per slice"),
    ("en 3D", "in 3D"),
    ("Remplir les trous", "Fill the holes"),
    (
        "Remplit les régions que le segment actif entoure, dans chaque coupe ou en 3D",
        "Fills the regions the active segment encloses, in each slice or in 3D",
    ),
    ("Marge (mm)", "Margin (mm)"),
    (
        "Agrandit (+) ou réduit (−) le segment actif de la distance donnée",
        "Grows (+) or shrinks (−) the active segment by the given distance",
    ),
    ("Rayon de lissage (mm)", "Smoothing radius (mm)"),
    ("Lisser", "Smooth"),
    (
        "Fermeture puis ouverture de ce rayon : comble les creux, retire les fuites plus étroites que deux rayons",
        "Closing then opening of this radius: fills the dents, removes the leaks narrower than two radii",
    ),
    (
        "Sans cette case, seul le fond est pris ; jamais un segment verrouillé ou masqué",
        "Without this box, only the background is taken; never a locked or hidden segment",
    ),
    (
        "Écraser les autres segments",
        "Overwrite the other segments",
    ),
    (
        "Voisinage 6-connexe (par les faces) ; distances en mm.",
        "6-connected neighbourhood (by faces); distances in mm.",
    ),
    ("Que font ces outils ?", "What do these tools do?"),
    (
        "Ces outils corrigent la forme du segment actif, celui choisi dans la légende, et de lui seul : les retouches habituelles d'une segmentation automatique. Chaque opération s'annule en une seule étape.",
        "These tools correct the shape of the active segment, the one chosen in the legend, and of it alone: the usual touch-ups of an automatic segmentation. Each operation is undone in a single step.",
    ),
    (
        "Un îlot est un morceau du segment détaché du reste : des voxels qui ne le touchent par aucune face.",
        "An island is a piece of the segment detached from the rest: voxels that touch it by no face.",
    ),
    (
        "ne conserve que le plus gros morceau et retire tous les autres.",
        "keeps only the largest piece and removes all the others.",
    ),
    (
        "retire seulement les morceaux plus petits que le volume donné, en mm³ (des taches parasites, par exemple), et garde les autres.",
        "removes only the pieces smaller than the given volume, in mm³ (stray specks, for instance), and keeps the others.",
    ),
    (
        "dans chaque coupe, toute zone de fond que le segment entoure complètement, sans toucher le bord de l'image, est remplie : un anneau devient un disque, et un tube creux est rempli même s'il est ouvert à ses extrémités.",
        "in each slice, every background region the segment fully encloses, without touching the image's border, is filled: a ring becomes a disc, and a hollow tube is filled even when open at its ends.",
    ),
    (
        "seules les cavités fermées dans toutes les directions sont remplies : l'intérieur d'un tube ouvert à ses extrémités reste vide.",
        "only the cavities closed in every direction are filled: the inside of a tube open at its ends stays empty.",
    ),
    (
        "Agrandit le segment de la distance donnée en mm (valeur positive) ou le réduit (valeur négative), dans les trois directions.",
        "Grows the segment by the given distance in mm (positive value) or shrinks it (negative value), in all three directions.",
    ),
    (
        "Ferme puis ouvre le segment avec une boule de ce rayon : comble les creux et les fentes étroites, puis retire les fuites et les excroissances plus étroites que deux rayons.",
        "Closes then opens the segment with a ball of this radius: fills the dents and narrow clefts, then removes the leaks and outgrowths narrower than two radii.",
    ),
    (
        "Sans cette case, les outils ne prennent que du fond : un voxel d'un autre segment lui reste. Cochée, ils peuvent prendre les voxels des autres segments. Un segment verrouillé ou masqué n'est jamais modifié, et un résultat qui viderait le segment est abandonné.",
        "Without this box, the tools only take background: a voxel of another segment stays its own. Checked, they may take the voxels of the other segments. A locked or hidden segment is never changed, and a result that would empty the segment is dropped.",
    ),
    ("Voisinage et distances", "Neighbourhood and distances"),
    (
        "Deux voxels se touchent quand ils partagent une face (6-connexité) : un voxel relié au reste seulement par une arête ou un coin forme un îlot à part. Distances et volumes tiennent compte de la taille réelle des voxels.",
        "Two voxels touch when they share a face (6-connectivity): a voxel joined to the rest only by an edge or a corner is an island of its own. Distances and volumes take the real size of the voxels into account.",
    ),
    (
        "valeur manquante ou illisible",
        "missing or unreadable value",
    ),
    (
        "Résultat abandonné : un segment a été verrouillé ou masqué pendant le calcul.",
        "Result dropped: a segment was locked or hidden during the computation.",
    ),
    (
        "Résultat abandonné : un trait était en cours ; relancer l'outil.",
        "Result dropped: a stroke was in progress; run the tool again.",
    ),
];

/// French → German (the entries of `EN`, in the same order).
const DE: &[(&str, &str)] = &[
    // Application, sign-in
    (
        "Chargement de la configuration…",
        "Konfiguration wird geladen…",
    ),
    ("Page introuvable", "Seite nicht gefunden"),
    ("Connecté", "Angemeldet"),
    ("Déconnexion", "Abmelden"),
    ("Connexion…", "Anmeldung…"),
    ("Connexion impossible : ", "Anmeldung nicht möglich: "),
    ("Réessayer", "Erneut versuchen"),
    ("Connexion annulée.", "Anmeldung abgebrochen."),
    (
        "iPadOS a fermé l'affichage faute de mémoire : la page a été rechargée et le travail non enregistré est perdu.",
        "iPadOS hat die Anzeige wegen Speichermangels geschlossen: Die Seite wurde neu geladen, nicht gespeicherte Arbeit ist verloren.",
    ),
    ("Changer…", "Ändern…"),
    ("Serveur", "Server"),
    ("Application iPad", "iPad-App"),
    ("Aucune source de données", "Keine Datenquelle"),
    ("Ouverture de la collection…", "Sammlung wird geöffnet…"),
    ("Collection", "Sammlung"),
    ("Retour au portail", "Zurück zum Portal"),
    (
        "Accès expiré. Relancez la visionneuse depuis le portail.",
        "Zugriff abgelaufen. Starten Sie den Viewer erneut über das Portal.",
    ),
    (
        "Accès refusé ou expiré",
        "Zugriff verweigert oder abgelaufen",
    ),
    (
        "Le lien d'ouverture n'est plus valide. Relancez la visionneuse depuis le portail.",
        "Der Startlink ist nicht mehr gültig. Starten Sie den Viewer erneut über das Portal.",
    ),
    (
        "Impossible d'ouvrir la collection",
        "Sammlung kann nicht geöffnet werden",
    ),
    (
        "Redirection vers le fournisseur d'identité…",
        "Weiterleitung zum Identitätsanbieter…",
    ),
    ("Session expirée. ", "Sitzung abgelaufen. "),
    ("Se reconnecter", "Erneut anmelden"),
    ("Langue", "Sprache"),
    ("Paramètres", "Einstellungen"),
    ("Aller à l'image de ce faisceau", "Zum Bild dieses Strahls"),
    ("Faisceau sans isocentre", "Strahl ohne Isozentrum"),
    ("Série RTPLAN vide", "Leere RTPLAN-Serie"),
    (
        "L'isocentre est hors de la série affichée.",
        "Das Isozentrum liegt außerhalb der angezeigten Serie.",
    ),
    ("Plan", "Plan"),
    ("RTPLAN indisponible : {e}", "RTPLAN nicht verfügbar: {e}"),
    ("RTPLAN illisible : {e}", "RTPLAN nicht lesbar: {e}"),
    (
        "Instances du RTPLAN indisponibles : {e}",
        "RTPLAN-Instanzen nicht verfügbar: {e}",
    ),
    (
        "Plan lu : « {name} », {n} faisceau(x).",
        "Plan gelesen: „{name}“, {n} Strahl(en).",
    ),
    (
        "Aucune série d'images dans le repère du plan.",
        "Keine Bildserie im Bezugssystem des Plans.",
    ),
    ("horaire", "im Uhrzeigersinn"),
    ("antihoraire", "gegen den Uhrzeigersinn"),
    ("Rayonnement inconnu", "Unbekannte Strahlung"),
    ("approuvé", "genehmigt"),
    ("non approuvé", "nicht genehmigt"),
    ("rejeté", "abgelehnt"),
    ("Plan RT", "RT-Plan"),
    ("Lire", "Lesen"),
    ("non chargé", "nicht geladen"),
    ("mise en place", "Einstellung"),
    ("Aller à l'isocentre", "Zum Isozentrum"),
    ("Retirer de l'affichage", "Aus der Anzeige entfernen"),
    ("Isocentres", "Isozentren"),
    ("Doses du plan", "Dosen des Plans"),
    ("Superposer", "Überlagern"),
    ("Prescription", "Verschreibung"),
    ("Intention", "Absicht"),
    ("Géométrie", "Geometrie"),
    ("Relu par", "Geprüft von"),
    ("bras {a}", "Gantry {a}"),
    ("coll. {a}", "Koll. {a}"),
    ("table {a}", "Tisch {a}"),
    ("{d}/fraction", "{d}/Fraktion"),
    ("DSA {d} mm", "SAD {d} mm"),
    ("DSP {d} mm", "SSD {d} mm"),
    ("{n} points de contrôle", "{n} Kontrollpunkte"),
    (
        "Curiethérapie : {n} application(s), non détaillée(s).",
        "Brachytherapie: {n} Applikation(en), nicht aufgeschlüsselt.",
    ),
    ("Faisceaux ({n})", "Strahlen ({n})"),
    ("prescrit {d}", "verschrieben {d}"),
    ("min. {d}", "min. {d}"),
    ("max. {d}", "max. {d}"),
    ("Groupe {n}", "Gruppe {n}"),
    (
        "{f} fractions, {b} faisceau(x)",
        "{f} Fraktionen, {b} Strahl(en)",
    ),
    ("Masquer les isocentres", "Isozentren ausblenden"),
    ("Afficher les isocentres", "Isozentren einblenden"),
    ("arc", "Bogen"),
    ("statique", "statisch"),
    (
        "{d} en {n} fractions ({f}/fraction)",
        "{d} in {n} Fraktionen ({f}/Fraktion)",
    ),
    ("filtre(s) en coin", "Keilfilter"),
    ("compensateur(s)", "Kompensator(en)"),
    ("bolus", "Bolus"),
    ("cache(s)", "Block/Blöcke"),
    (
        "Vue du faisceau : le plan n'est plus chargé.",
        "Strahlansicht: Der Plan ist nicht mehr geladen.",
    ),
    (
        "Vue du faisceau : le plan est masqué.",
        "Strahlansicht: Der Plan ist ausgeblendet.",
    ),
    (
        "Vue du faisceau : le plan n'est pas dans le repère de la CT.",
        "Strahlansicht: Der Plan liegt nicht im Bezugssystem des CT.",
    ),
    (
        "Vue du faisceau : le plan n'est pas dans le repère de l'IRM.",
        "Strahlansicht: Der Plan liegt nicht im Bezugssystem der MRT.",
    ),
    (
        "Vue du faisceau : faisceau introuvable dans le plan.",
        "Strahlansicht: Strahl im Plan nicht gefunden.",
    ),
    (
        "Vue du faisceau : le faisceau est masqué.",
        "Strahlansicht: Der Strahl ist ausgeblendet.",
    ),
    (
        "Vue du faisceau impossible : {why}.",
        "Strahlansicht nicht möglich: {why}.",
    ),
    ("Vue du faisceau", "Strahlansicht"),
    (
        "Vue du faisceau · {beam} · {plan}",
        "Strahlansicht · {beam} · {plan}",
    ),
    ("DSA {d} mm (supposée)", "SAD {d} mm (angenommen)"),
    (
        "← → points de contrôle · ↑ ↓ faisceaux · Échap pour quitter",
        "← → Kontrollpunkte · ↑ ↓ Strahlen · Esc zum Verlassen",
    ),
    ("Quitter", "Verlassen"),
    ("Quitter la vue du faisceau", "Strahlansicht verlassen"),
    ("Point de contrôle", "Kontrollpunkt"),
    (
        "Agit sur la 3D et la vue du faisceau",
        "Wirkt auf die 3D-Ansicht und die Strahlansicht",
    ),
    (
        "Vue du faisceau : aucune CT dans le repère du plan.",
        "Strahlansicht: kein CT im Bezugssystem des Plans.",
    ),
    ("Masquer ce faisceau", "Diesen Strahl ausblenden"),
    ("Afficher ce faisceau", "Diesen Strahl einblenden"),
    ("Charger", "Laden"),
    (
        "Charger les structures référencées par le plan",
        "Die vom Plan referenzierten Strukturen laden",
    ),
    (
        "Aucune CT de l'étude dans le repère du plan : ni faisceau en 3D, ni vue du faisceau.",
        "Kein CT der Studie im Bezugssystem des Plans: kein Strahl in 3D, keine Strahlansicht.",
    ),
    (
        "Vue du faisceau : aucun faisceau d'un plan montré dans le repère de la CT.",
        "Strahlansicht: kein Strahl eines angezeigten Plans im Bezugssystem des CT.",
    ),
    (
        "Vue du faisceau : aucun faisceau d'un plan montré dans le repère de l'IRM.",
        "Strahlansicht: kein Strahl eines angezeigten Plans im Bezugssystem der MRT.",
    ),
    ("Tangage du plateau", "Nickwinkel der Tischplatte"),
    ("Roulis du plateau", "Rollwinkel der Tischplatte"),
    ("Tangage du bras", "Nickwinkel der Gantry"),
    ("Angle du collimateur", "Kollimatorwinkel"),
    ("Angle de la table", "Tischwinkel"),
    (
        "Angle excentrique du plateau",
        "Exzentrischer Winkel der Tischplatte",
    ),
    ("DSA virtuelles absentes", "Virtuelle SAD fehlen"),
    (
        "DSA virtuelles absentes : pas de vue du faisceau",
        "Virtuelle SAD fehlen: keine Strahlansicht",
    ),
    (
        "DSA virtuelles {x} / {y} mm : source à leur moyenne",
        "Virtuelle SAD {x} / {y} mm: Quelle in ihrem Mittel",
    ),
    ("DSA virtuelles {x} / {y} mm", "Virtuelle SAD {x} / {y} mm"),
    ("DSA virtuelle {d} mm", "Virtuelle SAD {d} mm"),
    ("DSA moyenne {d} mm", "Mittlere SAD {d} mm"),
    ("couche {k} / {n}", "Schicht {k} / {n}"),
    (
        "{n} spots, densité sur une grille de {c} mm",
        "{n} Spots, Dichte auf einem {c}-mm-Raster",
    ),
    (
        ", {n} hors de la grille (illisibles ou à plus de {d} mm de l'axe)",
        ", {n} außerhalb des Rasters (unlesbar oder mehr als {d} mm von der Achse)",
    ),
    (
        "← → couches · ↑ ↓ faisceaux · Échap pour quitter",
        "← → Schichten · ↑ ↓ Strahlen · Esc zum Verlassen",
    ),
    ("1 spot", "1 Spot"),
    ("{n} spots", "{n} Spots"),
    (
        "Couches hors des paires de points de contrôle : lues point par point",
        "Schichten außerhalb der Kontrollpunktpaare: Punkt für Punkt gelesen",
    ),
    (
        "Spots illisibles au point de contrôle {k} : couche sans spots",
        "Unlesbare Spots am Kontrollpunkt {k}: Schicht ohne Spots",
    ),
    (
        "Spots au-delà du budget de lecture : couches lues sans leurs spots",
        "Spots über dem Lesebudget: Schichten ohne ihre Spots gelesen",
    ),
    (
        "Balayage {mode} : pas de spots à dessiner",
        "Scanmodus {mode}: keine Spots zu zeichnen",
    ),
    ("charge {q}", "Ladung {q}"),
    ("absent", "fehlt"),
    ("{v} (sans unité)", "{v} (ohne Einheit)"),
    ("{v} (unité {u} inconnue)", "{v} (unbekannte Einheit {u})"),
    ("1 couche", "1 Schicht"),
    ("{n} couches", "{n} Schichten"),
    ("mètres-set {m}", "Meterset {m}"),
    ("balayage {mode}", "Scan {mode}"),
    ("snout {id}", "Snout {id}"),
    ("snouts {id}", "Snouts {id}"),
    ("range shifter {id}", "Range Shifter {id}"),
    ("range shifters {id}", "Range Shifter {id}"),
    (
        "{n} dispositif(s) d'étalement latéral",
        "{n} laterale Aufstreuvorrichtung(en)",
    ),
    (
        "{n} modulateur(s) de parcours",
        "{n} Reichweitenmodulator(en)",
    ),
    (
        "{n} bloc(s) d'ions, non dessiné(s)",
        "{n} Ionenblock/-blöcke, nicht gezeichnet",
    ),
    ("Couche d'énergie", "Energieschicht"),
    ("Position du patient absente", "Patientenlage fehlt"),
    (
        "Position du patient inconnue ({p})",
        "Unbekannte Patientenlage ({p})",
    ),
    ("Angle du bras absent", "Gantrywinkel fehlt"),
    ("Isocentre absent", "Isozentrum fehlt"),
    (
        "{angle} illisible ou absent au point de contrôle {k}",
        "{angle} am Kontrollpunkt {k} unlesbar oder fehlend",
    ),
    (
        "plateau : tangage {p}, roulis {r}",
        "Tischplatte: Nickwinkel {p}, Rollwinkel {r}",
    ),
    (
        "Bras incliné (tangage {p})",
        "Geneigte Gantry (Nickwinkel {p})",
    ),
    ("{why} : non dessiné en 3D", "{why}: nicht in 3D gezeichnet"),
    ("{why} : non dessiné en 2D", "{why}: nicht in 2D gezeichnet"),
    (
        "{why} : non dessiné en 2D ni en 3D",
        "{why}: weder in 2D noch in 3D gezeichnet",
    ),
    (
        "DSA absente : {d} mm supposés",
        "SAD fehlt: {d} mm angenommen",
    ),
    (
        "{angle} absent : 0° supposé",
        "{angle} fehlt: 0° angenommen",
    ),
    (
        "Blocs lus, non dessinés",
        "Blöcke gelesen, nicht gezeichnet",
    ),
    (
        "Ouverture de l'applicateur dessinée à l'isocentre",
        "Applikatoröffnung im Isozentrum gezeichnet",
    ),
    (
        "Divergence d'électrons approchée",
        "Elektronendivergenz angenähert",
    ),
    (
        "Applicateur circulaire dessiné en polygone de {n} côtés (aire à 0,2 % près)",
        "Runder Applikator als Polygon mit {n} Seiten gezeichnet (Fläche auf 0,2 % genau)",
    ),
    (
        "Type de rayonnement absent : champ non dessiné",
        "Strahlungsart fehlt: Feld nicht gezeichnet",
    ),
    ("applicateur", "Applikator"),
    ("applicateur ∩ insert", "Applikator ∩ Einsatz"),
    ("protection", "Abschirmung"),
    (
        "Faisceau autre qu'électrons : champ non dessiné",
        "Kein Elektronenstrahl: Feld nicht gezeichnet",
    ),
    (
        "Applicateur absent ou illisible : champ non dessiné",
        "Applikator fehlt oder unlesbar: Feld nicht gezeichnet",
    ),
    (
        "Applicateur illisible : champ non dessiné",
        "Applikator unlesbar: Feld nicht gezeichnet",
    ),
    (
        "Bloc {n} illisible : champ non dessiné",
        "Block {n} unlesbar: Feld nicht gezeichnet",
    ),
    (
        "Bloc illisible : champ non dessiné",
        "Block unlesbar: Feld nicht gezeichnet",
    ),
    ("ouverture illisible", "Öffnung unlesbar"),
    ("Applicateur {id} ({size})", "Applikator {id} ({size})"),
    ("Applicateur ({size})", "Applikator ({size})"),
    ("insert", "Einsatz"),
    (
        "Bloc {kind}, points illisibles",
        "Block {kind}, Punkte unlesbar",
    ),
    ("Bloc {kind}, {n} points", "Block {kind}, {n} Punkte"),
    ("PC {k} / {n}", "KP {k} / {n}"),
    ("excentrique {a}", "exzentrisch {a}"),
    ("poids {w} ({mu} UM)", "Gewicht {w} ({mu} MU)"),
    ("poids {w} ({m})", "Gewicht {w} ({m})"),
    ("poids {w}", "Gewicht {w}"),
    ("champ fermé", "Feld geschlossen"),
    (
        "{kind} {open} / {pairs} paires ouvertes",
        "{kind} {open} / {pairs} Paare offen",
    ),
    (
        "MLC {n} couches ({pairs} paires), {open} ouvertes",
        "MLC {n} Lagen ({pairs} Paare), {open} offen",
    ),
    (
        "Dispositifs en séquence enrichie, non lus : champ non dessiné",
        "Strahlbegrenzungen in erweiterter Sequenz, nicht gelesen: Feld nicht gezeichnet",
    ),
    (
        "couche {n} : {pairs} paires à {d} mm de la source",
        "Lage {n}: {pairs} Paare in {d} mm Abstand von der Quelle",
    ),
    ("couche {n} : {pairs} paires", "Lage {n}: {pairs} Paare"),
    (
        "classe privée Varian lue comme un RT Plan ({uid})",
        "private Varian-Klasse als RT Plan gelesen ({uid})",
    ),
    ("Classe", "Klasse"),
    (
        "Dispositif {t} non pris en charge : champ non dessiné",
        "Strahlbegrenzung {t} nicht unterstützt: Feld nicht gezeichnet",
    ),
    (
        "Aucun dispositif de limitation : champ non dessiné",
        "Keine Strahlbegrenzung: Feld nicht gezeichnet",
    ),
    (
        "Champ non limité en {axis} : champ non dessiné",
        "Feld in {axis} nicht begrenzt: Feld nicht gezeichnet",
    ),
    (
        "Deux MLC déclarés : champ non dessiné",
        "Zwei MLC deklariert: Feld nicht gezeichnet",
    ),
    (
        "Positions {t} illisibles : champ non dessiné",
        "{t}-Positionen unlesbar: Feld nicht gezeichnet",
    ),
    (
        "Faisceau autre que photons : champ non dessiné",
        "Kein Photonenstrahl: Feld nicht gezeichnet",
    ),
    (
        "Plan RT : double-cliquer pour le lire dans l'onglet « Plan »",
        "RT-Plan: Doppelklick, um ihn im Reiter „Plan“ zu lesen",
    ),
    (
        "Cliquer pour choisir ce faisceau dans l'onglet « Plan »",
        "Klicken, um diesen Strahl im Reiter „Plan“ zu wählen",
    ),
    (
        "Histogramme dose-volume du RTDOSE",
        "Dosis-Volumen-Histogramm des RTDOSE",
    ),
    ("Dose par structure", "Dosis pro Struktur"),
    (
        "Histogramme dose-volume calculé",
        "Berechnetes Dosis-Volumen-Histogramm",
    ),
    (
        "Le RTSTRUCT n'est plus chargé.",
        "Das RTSTRUCT ist nicht mehr geladen.",
    ),
    (
        "La dose n'est pas encore chargée.",
        "Die Dosis ist noch nicht geladen.",
    ),
    (
        "Aucune structure fermée à analyser dans ce RTSTRUCT.",
        "Keine geschlossene Struktur in diesem RTSTRUCT zu analysieren.",
    ),
    ("Structure sans volume", "Struktur ohne Volumen"),
    ("Analyse", "Analyse"),
    (
        "Histogrammes dose-volume enregistrés dans le RTDOSE",
        "Im RTDOSE gespeicherte Dosis-Volumen-Histogramme",
    ),
    ("HDV du fichier", "DVH der Datei"),
    (
        "Ni la dose ni son plan ne référencent de RTSTRUCT.",
        "Weder die Dosis noch ihr Plan verweist auf ein RTSTRUCT.",
    ),
    (
        "Ouverture du plan référencé…",
        "Der referenzierte Plan wird geöffnet …",
    ),
    (
        "Ouverture des structures référencées…",
        "Die referenzierten Strukturen werden geöffnet …",
    ),
    (
        "Le RTPLAN référencé n'a pas pu être lu.",
        "Der referenzierte RTPLAN konnte nicht gelesen werden.",
    ),
    (
        "RTPLAN référencé absent de l'étude.",
        "Der referenzierte RTPLAN ist nicht in der Studie.",
    ),
    (
        "RTSTRUCT référencé absent de l'étude.",
        "Das referenzierte RTSTRUCT ist nicht in der Studie.",
    ),
    (
        "Le RTSTRUCT référencé n'a pas pu être ouvert.",
        "Das referenzierte RTSTRUCT konnte nicht geöffnet werden.",
    ),
    ("Structures", "Strukturen"),
    ("Calculer l'HDV", "DVH berechnen"),
    ("HDV {n}", "DVH {n}"),
    ("ROI {n}", "ROI {n}"),
    ("Volume (%)", "Volumen (%)"),
    ("Structure", "Struktur"),
    ("Volume (cm³)", "Volumen (cm³)"),
    ("V (%)", "V (%)"),
    ("Dose ({u})", "Dosis ({u})"),
    (
        "À {d} {u} : volume recevant au moins cette dose",
        "Bei {d} {u}: Volumen, das mindestens diese Dosis erhält",
    ),
    (
        "Calcul : {name} ({k} / {n})",
        "Berechnung: {name} ({k} / {n})",
    ),
    (
        "{n} structure(s) analysée(s).",
        "{n} Struktur(en) analysiert.",
    ),
    ("Masquer la courbe", "Kurve ausblenden"),
    ("Afficher la courbe", "Kurve einblenden"),
    ("HDV sans données", "DVH ohne Daten"),
    (
        "HDV de type non pris en charge",
        "DVH eines nicht unterstützten Typs",
    ),
    ("HDV incohérent", "Inkonsistentes DVH"),
    // DVH dose objectives
    ("Statistiques", "Statistiken"),
    ("Objectifs", "Ziele"),
    ("Conforme", "Erfüllt"),
    ("Non conforme", "Nicht erfüllt"),
    ("Non évaluable", "Nicht auswertbar"),
    (
        "Aucun objectif pour ces structures : en ajouter ci-dessous, ou dans config.json (doseObjectives).",
        "Keine Ziele für diese Strukturen: unten hinzufügen oder in config.json (doseObjectives).",
    ),
    ("Objectif", "Ziel"),
    ("Obtenu", "Erreicht"),
    ("Marge", "Abstand"),
    ("Résultat", "Ergebnis"),
    ("Retirer l'objectif", "Ziel entfernen"),
    ("Objectif de config.json", "Ziel aus config.json"),
    ("Ajouter", "Hinzufügen"),
    (
        "Syntaxe : Dmax<45Gy, Dmean<20Gy, D95%>=57Gy, D2cc<50Gy, V20Gy<30%, V95%>=98% ; une dose en % est un pourcentage de la dose de référence.",
        "Syntax: Dmax<45Gy, Dmean<20Gy, D95%>=57Gy, D2cc<50Gy, V20Gy<30%, V95%>=98%; eine Dosis in % ist ein Prozentsatz der Referenzdosis.",
    ),
    ("Objectif refusé : {e}.", "Ziel abgelehnt: {e}."),
    (
        "Cet objectif est déjà listé pour cette structure.",
        "Dieses Ziel ist für diese Struktur bereits aufgeführt.",
    ),
    ("règle {n}", "Regel {n}"),
    (
        "doseObjectives : la règle {n} ne nomme aucune structure",
        "doseObjectives: Regel {n} nennt keine Struktur",
    ),
    (
        "doseObjectives : « {o} » ({s}) refusé, {e}",
        "doseObjectives: „{o}“ ({s}) abgelehnt, {e}",
    ),
    ("Limite", "Grenze"),
    ("HDV indisponible ({e})", "DVH nicht verfügbar ({e})"),
    (
        "Dose de référence des objectifs en % : {d} Gy ({s}).",
        "Referenzdosis der Ziele in %: {d} Gy ({s}).",
    ),
    (
        "Pas de dose de prescription : les objectifs en % de la dose ne sont pas évaluables (saisir une dose de référence dans l'onglet Dose).",
        "Keine verordnete Dosis: Ziele in % der Dosis sind nicht auswertbar (Referenzdosis im Reiter Dosis eingeben).",
    ),
    ("Objectifs de dose", "Dosisziele"),
    ("objectif vide", "leeres Ziel"),
    (
        "mesure inconnue (Dmax, Dmin, Dmean, D95%, D2cc, V20Gy, V95%)",
        "unbekannte Größe (Dmax, Dmin, Dmean, D95%, D2cc, V20Gy, V95%)",
    ),
    ("nombre attendu", "Zahl erwartet"),
    (
        "unité de volume attendue après D (%, cc)",
        "Volumeneinheit nach D erwartet (%, cc)",
    ),
    (
        "unité de dose attendue après V (Gy, cGy, %)",
        "Dosiseinheit nach V erwartet (Gy, cGy, %)",
    ),
    (
        "opérateur attendu (<, <=, >, >=)",
        "Operator erwartet (<, <=, >, >=)",
    ),
    (
        "unité de dose attendue (Gy, cGy, %)",
        "Dosiseinheit erwartet (Gy, cGy, %)",
    ),
    (
        "unité de volume attendue (%, cc)",
        "Volumeneinheit erwartet (%, cc)",
    ),
    (
        "texte en trop après l'objectif",
        "überzähliger Text nach dem Ziel",
    ),
    ("valeur hors limites", "Wert außerhalb des Bereichs"),
    (
        "dose relative : objectif non évaluable",
        "relative Dosis: Ziel nicht auswertbar",
    ),
    (
        "pas de dose de prescription : saisir une dose de référence",
        "keine verordnete Dosis: Referenzdosis eingeben",
    ),
    (
        "volume de la structure inconnu",
        "Volumen der Struktur unbekannt",
    ),
    (
        "structure plus petite que le volume de l'objectif",
        "Struktur kleiner als das Volumen des Ziels",
    ),
    ("Dmoy", "Dmittel"),
    ("Version d'OxideViewer", "OxideViewer-Version"),
    ("inconnue", "unbekannt"),
    // About
    ("À propos", "Über"),
    ("Licence", "Lizenz"),
    ("AGPL-3.0 ou commerciale", "AGPL-3.0 oder kommerziell"),
    (
        "Logiciel libre sous AGPL-3.0 ; licence commerciale d'Alambec Inc. sur demande.",
        "Freie Software unter der AGPL-3.0; kommerzielle Lizenz der Alambec Inc. auf Anfrage.",
    ),
    ("Version", "Version"),
    ("Composants tiers", "Drittanbieter-Komponenten"),
    ("Licences et mentions", "Lizenzen und Hinweise"),
    (
        "Visionneuse DICOM web, écrite en Rust et WebAssembly.",
        "Web-DICOM-Viewer, geschrieben in Rust und WebAssembly.",
    ),
    (
        "Outil de recherche uniquement : OxideViewer n'est pas un dispositif médical.",
        "Nur für Forschungszwecke: OxideViewer ist kein Medizinprodukt.",
    ),
    (
        "Un logiciel d'Alambec Inc.",
        "Eine Software der Alambec Inc.",
    ),
    (
        "Intéressé ? Écrivez-nous à",
        "Interesse? Schreiben Sie uns an",
    ),
    // Study list
    ("Liste d'études", "Studienliste"),
    ("{n} étude(s)", "{n} Studie(n)"),
    ("Patient", "Patient"),
    ("ID patient", "Patienten-ID"),
    ("Date", "Datum"),
    ("Description", "Beschreibung"),
    ("Modalités", "Modalitäten"),
    ("Accession", "Accession"),
    ("Instances", "Instanzen"),
    ("Nom", "Name"),
    ("ID", "ID"),
    ("N° accession", "Accession-Nr."),
    ("Recherche…", "Suche…"),
    (
        "Impossible d'interroger le PACS : ",
        "PACS kann nicht abgefragt werden: ",
    ),
    (
        "Aucune étude ne correspond aux filtres.",
        "Keine Studie entspricht den Filtern.",
    ),
    (
        "Afficher les séries de l'étude",
        "Serien der Studie anzeigen",
    ),
    ("N°", "Nr."),
    ("Modalité", "Modalität"),
    ("CT, MR…", "CT, MR…"),
    ("Aucune étude.", "Keine Studie."),
    ("Ouvrir", "Öffnen"),
    ("Précédent", "Zurück"),
    ("Suivant", "Weiter"),
    ("Page {n}", "Seite {n}"),
    ("Recherche impossible : ", "Suche fehlgeschlagen: "),
    ("Séries indisponibles : ", "Serien nicht verfügbar: "),
    ("Chargement des séries…", "Serien werden geladen…"),
    ("(sans description)", "(ohne Beschreibung)"),
    // Viewer page
    ("Aucune étude demandée.", "Keine Studie angefordert."),
    ("Chargement de l'étude…", "Studie wird geladen…"),
    ("Étude indisponible : ", "Studie nicht verfügbar: "),
    ("Aucune série affichable.", "Keine anzeigbare Serie."),
    (
        "série absente des études ouvertes",
        "Serie keiner geöffneten Studie",
    ),
    ("Glisser une série ici", "Serie hierher ziehen"),
    ("Segmentation", "Segmentierung"),
    ("Mesures ({n})", "Messungen ({n})"),
    // Series panel
    ("Séries", "Serien"),
    ("im.", "Bld."),
    (
        "Téléchargement de la segmentation…",
        "Segmentierung wird heruntergeladen…",
    ),
    (
        "Ouverture de la série segmentée…",
        "Segmentierte Serie wird geöffnet…",
    ),
    (
        "Téléchargement des frames de la segmentation…",
        "Frames der Segmentierung werden heruntergeladen…",
    ),
    ("Lecture de la segmentation…", "Segmentierung wird gelesen…"),
    (
        "Affichage de la segmentation…",
        "Segmentierung wird angezeigt…",
    ),
    ("Rétrécir les miniatures", "Miniaturen verkleinern"),
    ("Agrandir les miniatures", "Miniaturen vergrößern"),
    (
        "Glisser vers un viewport ou double-cliquer",
        "In einen Viewport ziehen oder doppelklicken",
    ),
    (
        "Segmentation : glisser vers un viewport ou double-cliquer pour l'ouvrir sur sa série",
        "Segmentierung: in einen Viewport ziehen oder doppelklicken, um sie auf ihrer Serie zu öffnen",
    ),
    (
        "Cliquer pour sélectionner cette segmentation",
        "Klicken, um diese Segmentierung auszuwählen",
    ),
    (
        "Cliquer pour sélectionner ce segment",
        "Klicken, um dieses Segment auszuwählen",
    ),
    (
        "Annotations : glisser vers un viewport ou double-cliquer pour charger leurs zones et leurs mesures",
        "Annotationen: in einen Viewport ziehen oder doppelklicken, um ihre Zonen und Messungen zu laden",
    ),
    (
        "Rapport structuré : glisser vers un viewport ou double-cliquer",
        "Strukturierter Bericht: in einen Viewport ziehen oder doppelklicken",
    ),
    ("Série non affichable", "Serie kann nicht angezeigt werden"),
    ("Non affichable", "Nicht anzeigbar"),
    (
        "État de présentation : glisser vers un viewport ou double-cliquer",
        "Präsentationszustand: in einen Viewport ziehen oder doppelklicken",
    ),
    ("Métadonnées indisponibles", "Metadaten nicht verfügbar"),
    ("Non pris en charge", "Nicht unterstützt"),
    (
        "Table de fenêtrage approchée par une fenêtre linéaire",
        "Fensterungstabelle durch ein lineares Fenster angenähert",
    ),
    (
        "Table de présentation approchée par sa forme",
        "Präsentationstabelle durch ihre Form angenähert",
    ),
    (
        "Table de modalité approchée par une pente et une ordonnée",
        "Modalitätstabelle durch Steigung und Achsenabschnitt angenähert",
    ),
    (
        "{n} graphique(s) composé(s) non dessiné(s)",
        "{n} zusammengesetzte Grafik(en) nicht gezeichnet",
    ),
    (
        "{n} élément(s) en unités de matrice non dessiné(s)",
        "{n} Element(e) in Matrixeinheiten nicht gezeichnet",
    ),
    (
        "Surimpressions de l'image : {groups}",
        "Bild-Overlays: {groups}",
    ),
    (
        "Soustraction (masque) XA ignorée",
        "XA-Subtraktion (Maske) ignoriert",
    ),
    (
        "Profil colorimétrique ICC ignoré",
        "ICC-Farbprofil ignoriert",
    ),
    (
        "Élément mal formé ignoré : {what}",
        "Fehlerhaftes Element ignoriert: {what}",
    ),
    (
        "Palette de couleurs non appliquée",
        "Farbpalette nicht angewendet",
    ),
    (
        "Fenêtre appliquée telle quelle : Modality LUT incompatible",
        "Fenster unverändert angewendet: Modality LUT inkompatibel",
    ),
    (
        "Début de table ambigu (signé ou non) : lu comme non signé",
        "Tabellenanfang mehrdeutig (vorzeichenbehaftet oder nicht): als vorzeichenlos gelesen",
    ),
    (
        "Image non concernée par cet état de présentation",
        "Bild nicht von diesem Präsentationszustand erfasst",
    ),
    ("Aucun", "Keine"),
    ("(sans libellé)", "(ohne Bezeichnung)"),
    ("{n} image(s)", "{n} Bild(er)"),
    ("Calques", "Ebenen"),
    ("Avis", "Hinweise"),
    (
        "Série référencée absente de l'étude",
        "Referenzierte Serie nicht in der Studie",
    ),
    (
        "État de présentation non pris en charge",
        "Präsentationszustand nicht unterstützt",
    ),
    (
        "Aucun état de présentation dans cette série",
        "Kein Präsentationszustand in dieser Serie",
    ),
    (
        "État de présentation illisible : {e}",
        "Präsentationszustand nicht lesbar: {e}",
    ),
    (
        "État de présentation introuvable",
        "Präsentationszustand nicht gefunden",
    ),
    (
        "Série d'images indisponible : {e}",
        "Bildserie nicht verfügbar: {e}",
    ),
    ("délai dépassé", "Zeitüberschreitung"),
    (
        "Chargement : {n} / {total} images",
        "Laden: {n} / {total} Bilder",
    ),
    ("1 repérage à part", "1 Übersicht abgetrennt"),
    ("{n} repérages à part", "{n} Übersichten abgetrennt"),
    (
        "Une image de repérage (LOCALIZER) est mise à part : la pile ne montre que les coupes de la série",
        "Ein Übersichtsbild (LOCALIZER) wird abgetrennt: der Stapel zeigt nur die Schichten der Serie",
    ),
    (
        "{n} images de repérage (LOCALIZER) sont mises à part : la pile ne montre que les coupes de la série",
        "{n} Übersichtsbilder (LOCALIZER) werden abgetrennt: der Stapel zeigt nur die Schichten der Serie",
    ),
    ("Charger les mesures", "Messungen laden"),
    (
        "Charger les mesures de ce rapport",
        "Messungen dieses Berichts laden",
    ),
    // Toolbar
    ("Outils", "Werkzeuge"),
    ("Fenêtrage (bouton gauche)", "Fensterung (linke Maustaste)"),
    ("Déplacer", "Verschieben"),
    ("Déplacement", "Verschieben"),
    ("Zoom", "Zoom"),
    ("Défiler", "Blättern"),
    ("Défilement de la pile", "Durch den Stapel blättern"),
    ("Croix", "Fadenkreuz"),
    ("Curseur croisé (MPR)", "Fadenkreuz (MPR)"),
    ("Longueur", "Länge"),
    ("Mesure de longueur", "Längenmessung"),
    ("Angle", "Winkel"),
    (
        "Mesure d'angle (glisser puis cliquer)",
        "Winkelmessung (ziehen, dann klicken)",
    ),
    ("Ellipse", "Ellipse"),
    ("ROI ellipse", "Elliptische ROI"),
    ("Rectangle", "Rechteck"),
    ("ROI rectangle", "Rechteckige ROI"),
    ("Sonde", "Sonde"),
    ("Valeur en un point", "Wert an einem Punkt"),
    ("Flèche", "Pfeil"),
    ("Flèche annotée", "Beschrifteter Pfeil"),
    ("Angle de Cobb", "Cobb-Winkel"),
    ("Polygone", "Polygon"),
    ("Main levée", "Freihand"),
    ("Polyligne", "Polylinie"),
    ("moy", "Mittel"),
    ("segment", "Segment"),
    ("segments", "Segmente"),
    (
        "SUVmax {max} · SUVmoy {mean}",
        "SUVmax {max} · SUVmean {mean}",
    ),
    (
        "Dmax {max} {u} · Dmoy {mean} {u}",
        "Dmax {max} {u} · Dmean {mean} {u}",
    ),
    (
        "id;type;libellé;série;coupe;valeur;unité;moyenne;écart-type;min;max;aire_mm2;suv_max;dose_max_gy",
        "id;Typ;Beschriftung;Serie;Schicht;Wert;Einheit;Mittelwert;Standardabweichung;Min;Max;Fläche_mm2;SUV_max;Dosis_max_Gy",
    ),
    ("oxideviewer-mesures.csv", "oxideviewer-messungen.csv"),
    (
        "Angle de Cobb (deux glissers, un par segment)",
        "Cobb-Winkel (zweimal ziehen, einmal je Segment)",
    ),
    (
        "Longueur multi-segments (un clic par sommet, double-clic ou Entrée pour finir)",
        "Länge über mehrere Segmente (ein Klick je Eckpunkt, Doppelklick oder Eingabetaste zum Beenden)",
    ),
    (
        "ROI polygonale (un clic par sommet, double-clic, Entrée ou clic sur le premier sommet pour fermer)",
        "Polygonale ROI (ein Klick je Eckpunkt; Doppelklick, Eingabetaste oder Klick auf den ersten Eckpunkt zum Schließen)",
    ),
    (
        "ROI à main levée (glisser autour de la région)",
        "Freihand-ROI (um die Region herum ziehen)",
    ),
    ("Inverser", "Invertieren"),
    ("Pixels nets", "Scharfe Pixel"),
    (
        "Image clé : série source indisponible.",
        "Schlüsselbild: Quellserie nicht verfügbar.",
    ),
    (
        "image en cours de calcul, réessayez",
        "Bild wird noch berechnet, bitte erneut versuchen",
    ),
    (
        "Image clé non créée : {e}",
        "Schlüsselbild nicht erstellt: {e}",
    ),
    (
        "Images clés reconstruites",
        "Rekonstruierte Schlüsselbilder",
    ),
    ("image reconstruite", "rekonstruiertes Bild"),
    (
        "image reconstruite, épaisseur {mode} de {mm} mm",
        "rekonstruiertes Bild, {mode}-Schicht von {mm} mm",
    ),
    ("capture de la vue", "Aufnahme der Ansicht"),
    (
        "Pixels nets : chaque pixel dessiné en carré, sans lissage entre pixels (images, TEP et dose ; retenu pour les prochaines sessions)",
        "Scharfe Pixel: jedes Pixel als Quadrat gezeichnet, ohne Glättung zwischen den Pixeln (Bilder, PET und Dosis; für die nächsten Sitzungen gemerkt)",
    ),
    ("Rotation 90°", "Um 90° drehen"),
    ("MPR", "MPR"),
    ("Miroir horizontal", "Horizontal spiegeln"),
    ("Miroir vertical", "Vertikal spiegeln"),
    (" img/s", " B/s"),
    ("Ciné", "Cine"),
    ("Vitesse", "Geschwindigkeit"),
    (
        "Vitesse et sens du ciné",
        "Cine-Geschwindigkeit und -Richtung",
    ),
    ("Sens inverse", "Rückwärts"),
    (
        "Défile de la dernière coupe vers la première",
        "Spielt von der letzten bis zur ersten Schicht ab",
    ),
    ("Manipulation", "Navigation"),
    ("W/L", "W/L"),
    ("Autres mesures", "Weitere Messungen"),
    ("Orientation et capture", "Ausrichtung und Aufnahme"),
    (
        "Disposition et synchronisation",
        "Layout und Synchronisierung",
    ),
    ("Lignes de référence", "Referenzlinien"),
    ("Disposition", "Layout"),
    ("Disposition {n}", "Layout {n}"),
    (
        "Reconstruction multiplanaire",
        "Multiplanare Rekonstruktion",
    ),
    (
        "Lignes de référence : intersection de l'image active avec les autres viewports",
        "Referenzlinien: Schnitt des aktiven Bildes mit den anderen Viewports",
    ),
    ("Synchro coupes", "Schicht-Sync"),
    ("Synchro W/L", "W/L-Sync"),
    (
        "Les autres viewports suivent la position de l'image active (séries parallèles du même repère)",
        "Die anderen Viewports folgen der Position des aktiven Bildes (parallele Serien desselben Bezugssystems)",
    ),
    (
        "Les autres viewports de même modalité prennent le fenêtrage de l'image active",
        "Die anderen Viewports derselben Modalität übernehmen die Fensterung des aktiven Bildes",
    ),
    ("Capture PNG", "PNG-Aufnahme"),
    ("Tags DICOM", "DICOM-Tags"),
    ("Tags DICOM de la série", "DICOM-Tags der Serie"),
    ("Instance précédente", "Vorherige Instanz"),
    ("Instance suivante", "Nächste Instanz"),
    ("Instance {n} / {total}", "Instanz {n} / {total}"),
    ("Chargement des métadonnées…", "Metadaten werden geladen…"),
    ("Aucune instance", "Keine Instanz"),
    ("Fermer", "Schließen"),
    (
        "Rechercher un tag, un nom ou une valeur",
        "Tag, Namen oder Wert suchen",
    ),
    ("{n} / {total} attribut(s)", "{n} / {total} Attribut(e)"),
    ("Tag", "Tag"),
    ("Valeur", "Wert"),
    // Segmentation panel
    ("Pinceau", "Pinsel"),
    ("Gomme", "Radierer"),
    ("Seuil", "Schwellenwert"),
    ("Ciseaux", "Schere"),
    ("Remplir", "Füllen"),
    ("Crayon", "Stift"),
    (
        "Tracer un contour fermé : il est rempli au relâchement (Maj : effacer).",
        "Geschlossene Kontur zeichnen: Sie wird beim Loslassen gefüllt (Umschalt: löschen).",
    ),
    ("Rayon (mm)", "Radius (mm)"),
    ("Segmentations", "Segmentierungen"),
    (
        "Nouvelle segmentation superposée",
        "Neue überlagerte Segmentierung",
    ),
    ("+ Nouvelle", "+ Neu"),
    ("Nom de la segmentation", "Name der Segmentierung"),
    (
        "Aller à la coupe du milieu du segment",
        "Zur mittleren Schicht des Segments springen",
    ),
    (
        "Aller à la coupe du grand axe",
        "Zur Schicht der Längsachse springen",
    ),
    ("{n} voxels", "{n} Voxel"),
    ("valeurs en attente", "Werte ausstehend"),
    ("en pixels", "in Pixeln"),
    (
        "Composante solide : {v} mm³ · Ø {d} mm",
        "Solide Komponente: {v} mm³ · Ø {d} mm",
    ),
    (
        "Proposition selon la grille du dépistage initial de Lung-RADS v2022 : les examens antérieurs ne sont pas pris en compte.",
        "Vorschlag nach dem Schema der Erstuntersuchung von Lung-RADS v2022: Voruntersuchungen werden nicht berücksichtigt.",
    ),
    ("calcification bénigne", "benigne Verkalkung"),
    ("graisse", "Fett"),
    ("solide, Ø moyen {d} mm", "solide, mittlerer Ø {d} mm"),
    (
        "juxtapleural, Ø moyen {d} mm",
        "juxtapleural, mittlerer Ø {d} mm",
    ),
    ("voie aérienne sous-segmentaire", "subsegmentaler Atemweg"),
    (
        "voie aérienne segmentaire ou plus proximale",
        "segmentaler oder weiter proximaler Atemweg",
    ),
    (
        "partiellement solide, Ø moyen {d} mm, composante solide Ø {s} mm",
        "teilsolide, mittlerer Ø {d} mm, solide Komponente Ø {s} mm",
    ),
    (
        "partiellement solide, Ø moyen {d} mm",
        "teilsolide, mittlerer Ø {d} mm",
    ),
    (
        "non solide, Ø moyen {d} mm",
        "nicht solide, mittlerer Ø {d} mm",
    ),
    ("kyste à paroi épaisse", "dickwandige Zyste"),
    ("kyste multiloculaire", "multilokuläre Zyste"),
    ("spiculé", "spikuliert"),
    (
        "plusieurs morceaux sur la coupe du grand axe, mesurés ensemble",
        "mehrere Teile auf der Schicht der langen Achse, zusammen gemessen",
    ),
    ("« {q} »", "„{q}“"),
    (
        "sans réponse, compté « non » : {questions}",
        "unbeantwortet, als „nein“ gewertet: {questions}",
    ),
    (
        "kyste à paroi fine uniloculaire : non classé dans Lung-RADS",
        "dünnwandige unilokuläre Zyste: in Lung-RADS nicht klassifiziert",
    ),
    (
        "kyste avec opacité : à classer par le lecteur",
        "Zyste mit Verdichtung: vom Befunder einzustufen",
    ),
    (
        "constat hors de la grille : à classer par le lecteur",
        "Befund außerhalb des Schemas: vom Befunder einzustufen",
    ),
    (
        "pas de proposition : type de constat sans réponse",
        "kein Vorschlag: Befundtyp unbeantwortet",
    ),
    (
        "pas de proposition : « {q} » sans réponse",
        "kein Vorschlag: „{q}“ unbeantwortet",
    ),
    (
        "pas de proposition : segment vide, sans taille",
        "kein Vorschlag: leeres Segment, keine Größe",
    ),
    (
        "pas de proposition : taille en pixels seulement (série sans géométrie)",
        "kein Vorschlag: Größe nur in Pixeln (Serie ohne Geometrie)",
    ),
    (
        "pas de proposition : composante solide inconnue (valeurs en attente)",
        "kein Vorschlag: solide Komponente unbekannt (Werte ausstehend)",
    ),
    ("Catégorie retenue", "Gewählte Kategorie"),
    ("Proposition", "Vorschlag"),
    ("proposé : {c}", "vorgeschlagen: {c}"),
    ("aucune", "keine"),
    (
        "Lung-RADS de l'examen : {c}",
        "Lung-RADS der Untersuchung: {c}",
    ),
    (
        "Catégorie Lung-RADS la plus haute des segments (choix du lecteur, sinon proposition)",
        "Höchste Lung-RADS-Kategorie der Segmente (Wahl des Befunders, sonst Vorschlag)",
    ),
    (
        "Catégorie Lung-RADS retenue du segment",
        "Gewählte Lung-RADS-Kategorie des Segments",
    ),
    (
        "Lung-RADS désactivé pour ce workflow : {e}",
        "Lung-RADS für diesen Workflow deaktiviert: {e}",
    ),
    (
        "Catégorie Lung-RADS v2022 proposée pour chaque nodule.",
        "Lung-RADS-v2022-Kategorie für jeden Knoten vorgeschlagen.",
    ),
    ("Mesures du segment", "Messungen des Segments"),
    ("Masquer le segment", "Segment ausblenden"),
    ("Afficher le segment", "Segment einblenden"),
    (
        "Supprimer cette segmentation ? Les modifications non exportées seront perdues.",
        "Diese Segmentierung löschen? Nicht exportierte Änderungen gehen verloren.",
    ),
    (
        "Aucune série segmentable dans le viewport actif.",
        "Keine segmentierbare Serie im aktiven Viewport.",
    ),
    ("Couleur du segment", "Segmentfarbe"),
    ("Nom du segment", "Segmentname"),
    (
        "Nom donné par la caractérisation : modifier la caractérisation pour le changer",
        "Name aus der Charakterisierung: zum Ändern die Charakterisierung ändern",
    ),
    ("Masquer", "Ausblenden"),
    ("Afficher", "Einblenden"),
    ("Verrouiller", "Sperren"),
    ("Déverrouiller", "Entsperren"),
    ("Supprimer le segment", "Segment löschen"),
    (
        "Modifier la caractérisation",
        "Charakterisierung bearbeiten",
    ),
    ("À caractériser", "Zu charakterisieren"),
    ("+ Segment", "+ Segment"),
    ("Opacité", "Deckkraft"),
    ("Contour", "Kontur"),
    (
        "Remplit les coupes vides entre deux coupes contourées du segment actif, dans l'orientation de la vue active (axiale, coronale, sagittale ou oblique)",
        "Füllt die leeren Schichten zwischen zwei gezeichneten Schichten des aktiven Segments, in der Ausrichtung der aktiven Ansicht (axial, koronal, sagittal oder schräg)",
    ),
    (
        "Interpolation : {n} coupe(s) {orientation} complétée(s).",
        "Interpolation: {n} {orientation} Schicht(en) ergänzt.",
    ),
    ("axiales", "axiale"),
    ("coronales", "koronale"),
    ("sagittales", "sagittale"),
    ("obliques", "schräge"),
    (
        "Interpoler entre les coupes",
        "Zwischen Schichten interpolieren",
    ),
    ("Annuler (Ctrl+Z)", "Rückgängig (Strg+Z)"),
    ("↶ Annuler", "↶ Rückgängig"),
    (
        "Rétablir (Ctrl+Maj+Z)",
        "Wiederherstellen (Strg+Umschalt+Z)",
    ),
    ("↷ Rétablir", "↷ Wiederherstellen"),
    (
        "Génère la segmentation (SEG) et les caractérisations (SR), vérifiées et complètes ; « Exporter vers le PACS » les envoie",
        "Erzeugt die Segmentierung (SEG) und die Charakterisierungen (SR), verifiziert und vollständig; „Ins PACS exportieren“ sendet sie",
    ),
    ("Terminer : SEG + SR", "Abschließen: SEG + SR"),
    ("Aucun segment à mettre", "Kein Segment hinzuzufügen"),
    ("✓ Aucun segment à mettre", "✓ Kein Segment hinzuzufügen"),
    (
        "Confirme que la série ne contient aucun segment à mettre : « Terminer » génère alors un SR sans segmentation",
        "Bestätigt, dass die Serie kein hinzuzufügendes Segment enthält: „Abschließen: SEG + SR“ erzeugt dann einen SR ohne Segmentierung",
    ),
    (
        "Aucun segment dessiné : peindre un segment, ou confirmer « Aucun segment à mettre ».",
        "Kein Segment gezeichnet: ein Segment malen oder „Kein Segment hinzuzufügen“ bestätigen.",
    ),
    (
        "Terminé : rapport (SR) « aucun segment » généré, vérifié et complet, sans segmentation (SEG) ; « Exporter vers le PACS » l'envoie.",
        "Abgeschlossen: Bericht (SR) „kein Segment“ erzeugt, verifiziert und vollständig, ohne Segmentierung (SEG); „Ins PACS exportieren“ sendet ihn.",
    ),
    (
        "Rapport (SR {state}) « aucun segment » enregistré sur le PACS.",
        "Bericht (SR {state}) „kein Segment“ im PACS gespeichert.",
    ),
    (
        "Rapport « aucun segment » chargé : la série a été lue sans segment à mettre.",
        "Bericht „kein Segment“ geladen: die Serie wurde ohne hinzuzufügendes Segment befundet.",
    ),
    (
        "{n} segment(s) à caractériser.",
        "{n} Segment(e) zu charakterisieren.",
    ),
    ("Envoi…", "Senden…"),
    ("Exporter vers le PACS", "Ins PACS exportieren"),
    (
        " Segments qui se chevauchent : répartis en {n} couches.",
        " Überlappende Segmente: auf {n} Ebenen verteilt.",
    ),
    ("probabilité", "Wahrscheinlichkeit"),
    ("occupation", "Belegung"),
    (
        " Segmentation fractionnaire ({kind}) : affichée à partir de 50 %, son opacité suivant la fraction.",
        " Fraktionale Segmentierung ({kind}): ab 50 % angezeigt, die Deckkraft folgt dem Anteil.",
    ),
    (
        " Ses valeurs varient (carte de valeurs) : fenêtre et couleurs se règlent sous ses segments, la valeur s'affiche sous le pointeur.",
        " Die Werte variieren (Wertekarte): Fenster und Farben werden unter den Segmenten eingestellt, der Wert wird unter dem Zeiger angezeigt.",
    ),
    (
        " {n} segment(s) numéroté(s) au-delà de 255 ignoré(s).",
        " {n} Segment(e) mit Nummer über 255 ignoriert.",
    ),
    (
        " {n} suivi(s) de segment à UID invalide ignoré(s).",
        " {n} Segment-Tracking-UID(s), die keine gültigen UIDs sind, ignoriert.",
    ),
    (
        "uidPrefix de config.json refusé, {e}. Aucune segmentation ni aucun rapport ne peut être enregistré.",
        "uidPrefix aus config.json abgelehnt, {e}. Weder Segmentierungen noch Berichte können gespeichert werden.",
    ),
    ("Télécharger", "Herunterladen"),
    (
        "Télécharge la segmentation (SEG) et ses caractérisations (SR) en fichiers DICOM",
        "Lädt die Segmentierung (SEG) und ihre Charakterisierungen (SR) als DICOM-Dateien herunter",
    ),
    (
        "La segmentation ou ses caractérisations ont changé depuis « Terminer » : terminer de nouveau avant de télécharger.",
        "Die Segmentierung oder ihre Charakterisierungen haben sich seit „Abschließen“ geändert: Schließen Sie vor dem Herunterladen erneut ab.",
    ),
    ("Téléchargé : {file}.", "Heruntergeladen: {file}."),
    (
        "Téléchargement impossible : {e}",
        "Herunterladen fehlgeschlagen: {e}",
    ),
    (
        "La segmentation enregistrée sur le PACS n'a pas pu être relue ({e}) : seules les caractérisations (SR) sont téléchargées.",
        "Die im PACS gespeicherte Segmentierung konnte nicht zurückgelesen werden ({e}): Nur die Charakterisierungen (SR) werden heruntergeladen.",
    ),
    ("Album en lecture seule", "Schreibgeschütztes Album"),
    (
        "Interpolation : aucune coupe à compléter.",
        "Interpolation: keine Schicht zu ergänzen.",
    ),
    (
        "Interpolation : {n} coupe(s) complétée(s).",
        "Interpolation: {n} Schicht(en) ergänzt.",
    ),
    // Questionnaire
    (
        "Caractérisation du segment",
        "Charakterisierung des Segments",
    ),
    ("Caractérisation · ", "Charakterisierung · "),
    ("Commentaire", "Kommentar"),
    ("Annuler", "Abbrechen"),
    ("Enregistrer", "Speichern"),
    // Measurements panel
    ("Mesures", "Messungen"),
    ("Libellé", "Bezeichnung"),
    ("Afficher la coupe", "Schicht anzeigen"),
    ("Supprimer", "Löschen"),
    ("Aucune mesure.", "Keine Messung."),
    ("Exporter en CSV", "Als CSV exportieren"),
    ("Exporter en PNG", "Als PNG exportieren"),
    (
        "Guide et éditeur de workflow sans code : créer le fichier JSON d'un questionnaire",
        "Leitfaden und Workflow-Editor ohne Code: die JSON-Datei eines Fragebogens erstellen",
    ),
    ("Éditeur de workflow", "Workflow-Editor"),
    (
        "Télécharge les zones et les mesures (ANN) en fichier DICOM",
        "Lädt die Zonen und Messungen (ANN) als DICOM-Datei herunter",
    ),
    (
        "Télécharge les zones et les mesures (ANN) et leurs caractérisations (SR) en fichiers DICOM",
        "Lädt die Zonen und Messungen (ANN) und ihre Merkmale (SR) als DICOM-Dateien herunter",
    ),
    ("Retour", "Zurück"),
    ("Revenir au zoom précédent", "Zurück zum vorherigen Zoom"),
    (
        "Glisser sur le graphique pour zoomer sur une zone.",
        "Über das Diagramm ziehen, um einen Bereich zu vergrößern.",
    ),
    (
        "Enregistre les mesures sur le PACS (DICOM SR, TID 1500)",
        "Speichert die Messungen im PACS (DICOM SR, TID 1500)",
    ),
    ("Enregistrer sur le PACS (SR)", "Im PACS speichern (SR)"),
    ("Longueur ", "Länge "),
    ("Texte de la flèche", "Pfeiltext"),
    // Viewport
    ("Coupe", "Schicht"),
    ("Coupe ", "Schicht "),
    ("Lum. ", "Hell. "),
    ("indice", "Index"),
    (" · Contr. ", " · Kontr. "),
    ("Ép. ", "SD "),
    ("Oblique ", "Schräg "),
    ("MIP ", "MIP "),
    ("MinIP ", "MinIP "),
    ("Moy. ", "Mittel "),
    (" coupes)", " Schichten)"),
    ("Épaisseur en calcul", "Schichtdicke wird berechnet"),
    ("Aperçu", "Vorschau"),
    (
        "Déplacer le point du réticule",
        "Fadenkreuzpunkt verschieben",
    ),
    (
        "Tourner les plans (Maj : par pas de 15°)",
        "Ebenen drehen (Umschalt: in 15°-Schritten)",
    ),
    ("Déplacer ce plan", "Diese Ebene verschieben"),
    ("Épaisseur", "Schichtdicke"),
    (
        "Épaisseur (MIP, MinIP, moyenne)",
        "Schichtdicke (MIP, MinIP, Mittel)",
    ),
    ("Mode de projection", "Projektionsart"),
    ("Coupe fine, sans épaisseur", "Dünne Schicht, ohne Dicke"),
    (
        "Projection d'intensité maximale",
        "Maximumintensitätsprojektion",
    ),
    (
        "Projection d'intensité minimale",
        "Minimumintensitätsprojektion",
    ),
    ("Moyenne", "Mittelwert"),
    (
        "Moyenne des valeurs dans l'épaisseur",
        "Mittelwert der Werte in der Schichtdicke",
    ),
    (
        "Maj + clic : les trois plans MPR",
        "Umschalt + Klick: alle drei MPR-Ebenen",
    ),
    (
        "Épaisseur indisponible : {why}",
        "Keine Schichtdicke: {why}",
    ),
    ("aucune série", "keine Serie"),
    ("vue 3D", "3D-Ansicht"),
    ("rapport ou document", "Bericht oder Dokument"),
    ("lame entière", "Ganzer Objektträger"),
    ("images couleur", "Farbbilder"),
    ("dose RT", "RT-Dosis"),
    ("une seule image", "ein einzelnes Bild"),
    ("Fenêtres CT", "CT-Fenster"),
    (
        "Fenêtres CT indisponibles : {why}",
        "Keine CT-Fenster: {why}",
    ),
    ("pas un scanner", "kein CT"),
    ("série en chargement", "Serie wird geladen"),
    ("Foie", "Leber"),
    ("Cerveau", "Gehirn"),
    ("Dose : plan central", "Dosis: zentrale Ebene"),
    ("moy.", "Mittel"),
    ("plan central", "zentrale Ebene"),
    ("Chargement…", "Laden…"),
    ("Chargement de la lame…", "Objektträger wird geladen…"),
    ("Zones", "Zonen"),
    (
        " {n} zone(s) non caractérisée(s) : absente(s) du SR.",
        " {n} Zone(n) nicht charakterisiert: nicht im SR enthalten.",
    ),
    ("Zone {n}", "Zone {n}"),
    ("Couleur de la zone", "Zonenfarbe"),
    ("Nom de la zone", "Zonenname"),
    ("Supprimer la zone", "Zone löschen"),
    (
        "Revenir au choix du workflow ; les zones sont conservées",
        "Zurück zur Workflow-Auswahl; die Zonen bleiben erhalten",
    ),
    (
        "Tracer un contour fermé : il est ajouté à la zone au relâchement (Maj : retirer).",
        "Geschlossene Kontur zeichnen: Sie wird beim Loslassen zur Zone hinzugefügt (Umschalt: entfernen).",
    ),
    (
        "La précision du tracé suit le zoom : zoomer pour un bord plus fin.",
        "Die Zeichengenauigkeit folgt dem Zoom: Vergrößern Sie für einen feineren Rand.",
    ),
    ("Rayon (px écran)", "Radius (Bildschirm-px)"),
    ("+ Zone", "+ Zone"),
    (
        "{n} zone(s) à caractériser.",
        "{n} Zone(n) zu charakterisieren.",
    ),
    (
        "{z} zone(s) et {m} mesure(s) chargée(s).",
        "{z} Zone(n) und {m} Messung(en) geladen.",
    ),
    (
        "{z} zone(s), {m} mesure(s) (ANN) et {n} caractérisation(s) (SR) enregistrées sur le PACS.{note}",
        "{z} Zone(n), {m} Messung(en) (ANN) und {n} Charakterisierung(en) (SR) im PACS gespeichert.{note}",
    ),
    (
        "{n} mesure(s) enregistrée(s) sur le PACS (SR, et ANN pour les lames){note}.",
        "{n} Messung(en) im PACS gespeichert (SR, und ANN für Objektträger){note}.",
    ),
    (
        "Envoie les zones et les mesures (ANN) et les caractérisations (SR) au PACS",
        "Sendet die Zonen und Messungen (ANN) sowie die Charakterisierungen (SR) an das PACS",
    ),
    (
        "Envoie les zones et les mesures (ANN) au PACS",
        "Sendet die Zonen und Messungen (ANN) an das PACS",
    ),
    ("Terminer : ANN + SR", "Abschließen: ANN + SR"),
    ("Enregistrer les zones (ANN)", "Zonen speichern (ANN)"),
    ("Caractérisation de la zone", "Charakterisierung der Zone"),
    (
        "{n} question(s) par zone, enregistrées en SR avec les annotations (ANN).",
        "{n} Frage(n) pro Zone, als SR mit den Annotationen (ANN) gespeichert.",
    ),
    (
        "Zones nommées librement, enregistrées en annotations (ANN).",
        "Frei benannte Zonen, als Annotationen (ANN) gespeichert.",
    ),
    ("Niveau {n}/{total}", "Stufe {n}/{total}"),
    ("Grossissement ×{m}", "Vergrößerung ×{m}"),
    (
        "MPR indisponible pour une lame de microscopie.",
        "MPR ist für einen Mikroskopie-Objektträger nicht verfügbar.",
    ),
    (
        "Les outils de segmentation et de mesure ne sont pas encore disponibles pour les lames de microscopie.",
        "Segmentierungs- und Messwerkzeuge sind für Mikroskopie-Objektträger noch nicht verfügbar.",
    ),
    ("Image illisible : {e}", "Bild nicht lesbar: {e}"),
    (
        "Table de couleurs illisible : {e}",
        "Farbtabelle nicht lesbar: {e}",
    ),
    // Frames the server transcodes, or refuses to (transcoding.rs)
    ("pas de décodeur local", "kein lokaler Decoder"),
    (
        "pas de décodeur local pour cette variante : {reason}",
        "kein lokaler Decoder für diese Variante: {reason}",
    ),
    (
        "Décodé par le serveur : {syntax} — {reason}",
        "Vom Server decodiert: {syntax} — {reason}",
    ),
    (
        "{syntax} : {reason}, et le serveur refuse de transcoder (HTTP {status})",
        "{syntax}: {reason}, und der Server verweigert die Transkodierung (HTTP {status})",
    ),
    (
        "{syntax}, transcodé par le serveur : {e}",
        "{syntax}, vom Server transkodiert: {e}",
    ),
    (
        "le serveur n'a pas donné la syntaxe de transfert de la frame",
        "der Server hat die Transfersyntax des Frames nicht angegeben",
    ),
    // Status messages
    (
        "Segmentation enregistrée sur le PACS ({n} frames).",
        "Segmentierung im PACS gespeichert ({n} Frames).",
    ),
    (
        "Échec : instance refusée par le PACS (code {n}).",
        "Fehlgeschlagen: Instanz vom PACS abgelehnt (Code {n}).",
    ),
    (
        "Échec : rapport refusé par le PACS (code {n}).",
        "Fehlgeschlagen: Bericht vom PACS abgelehnt (Code {n}).",
    ),
    ("Échec de l'envoi : {e}", "Senden fehlgeschlagen: {e}"),
    ("Export impossible : {e}", "Export fehlgeschlagen: {e}"),
    ("Rapport impossible : {e}", "Bericht fehlgeschlagen: {e}"),
    (
        "Aucun segment caractérisé : ouvrir le questionnaire d'un segment (?).",
        "Kein Segment charakterisiert: Öffnen Sie den Fragebogen eines Segments (?).",
    ),
    (
        "Segmentation (SEG) et {n} caractérisation(s) (SR {state}) enregistrées sur le PACS.{note}",
        "Segmentierung (SEG) und {n} Charakterisierung(en) (SR {state}) im PACS gespeichert.{note}",
    ),
    (
        "{n} caractérisation(s) (SR {state}) enregistrée(s) sur le PACS ; la segmentation (SEG), inchangée, n'est pas renvoyée.{note}",
        "{n} Charakterisierung(en) (SR {state}) im PACS gespeichert; die unveränderte Segmentierung (SEG) wird nicht erneut gesendet.{note}",
    ),
    ("vérifié", "verifiziert"),
    ("brouillon", "Entwurf"),
    (
        "Segmentation (SEG) et caractérisations (SR) vérifiées déjà enregistrées sur le PACS, sans changement.",
        "Segmentierung (SEG) und verifizierte Charakterisierungen (SR) bereits unverändert im PACS gespeichert.",
    ),
    (
        "Terminé : segmentation (SEG) et {n} caractérisation(s) (SR) générées, vérifiées et complètes ; « Exporter vers le PACS » les envoie.{note}",
        "Abgeschlossen: Segmentierung (SEG) und {n} Charakterisierung(en) (SR) erzeugt, verifiziert und vollständig; „Ins PACS exportieren“ sendet sie.{note}",
    ),
    (
        "Terminé : {n} caractérisation(s) (SR) générée(s), vérifiée(s) et complète(s), sur la segmentation (SEG) déjà enregistrée ; « Exporter vers le PACS » les envoie.{note}",
        "Abgeschlossen: {n} Charakterisierung(en) (SR) erzeugt, verifiziert und vollständig, zur bereits gespeicherten Segmentierung (SEG); „Ins PACS exportieren“ sendet sie.{note}",
    ),
    (
        "La segmentation ou ses caractérisations ont changé depuis « Terminer » : terminer de nouveau avant d'exporter.",
        "Die Segmentierung oder ihre Charakterisierungen haben sich seit „Abschließen: SEG + SR“ geändert: Schließen Sie vor dem Exportieren erneut ab.",
    ),
    (
        "Segmentation déjà enregistrée sur le PACS : inchangée, elle n'est pas renvoyée.",
        "Segmentierung bereits im PACS gespeichert: Sie ist unverändert und wird nicht erneut gesendet.",
    ),
    (
        " {n} segment(s) non caractérisé(s) : absent(s) du SR.",
        " {n} Segment(e) nicht charakterisiert: nicht im SR enthalten.",
    ),
    (
        "Segmentation chargée : « {name} », {count} segment(s) ; {layers} segmentation(s) sur la série.",
        "Segmentierung geladen: „{name}“, {count} Segment(e); {layers} Segmentierung(en) auf der Serie.",
    ),
    (
        " Lue frame par frame : le serveur ne fournit pas son fichier DICOM.",
        " Frame für Frame gelesen: Der Server liefert ihre DICOM-Datei nicht.",
    ),
    (
        " La SEG ne nomme pas sa série : retrouvée par les images qu'elle cite.",
        " Die SEG nennt ihre Serie nicht: anhand der von ihr aufgeführten Bilder gefunden.",
    ),
    (
        " La SEG ne nomme pas sa série : retrouvée par sa géométrie (même repère, une coupe sous chaque frame).",
        " Die SEG nennt ihre Serie nicht: anhand ihrer Geometrie gefunden (gleicher Bezugsrahmen, eine Schicht unter jedem Frame).",
    ),
    (
        "requête bloquée ou interrompue",
        "Anfrage blockiert oder unterbrochen",
    ),
    (
        "Segmentation illisible : le serveur ne fournit ni son fichier DICOM ({cause}) ni ses métadonnées ({e}).",
        "Segmentierung nicht lesbar: Der Server liefert weder ihre DICOM-Datei ({cause}) noch ihre Metadaten ({e}).",
    ),
    (
        "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et ses métadonnées ne disent pas quel segment ni quelle coupe porte chaque frame ({described} décrite(s) sur {frames}) ; certains serveurs les omettent pour les grosses segmentations.",
        "Segmentierung nicht lesbar: Der Server liefert ihre DICOM-Datei nicht ({cause}), und ihre Metadaten geben nicht an, welches Segment und welche Schicht jeder Frame enthält ({described} von {frames} beschrieben); manche Server lassen diese Angaben bei großen Segmentierungen weg.",
    ),
    (
        "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et ses métadonnées sont inutilisables ({e}).",
        "Segmentierung nicht lesbar: Der Server liefert ihre DICOM-Datei nicht ({cause}), und ihre Metadaten sind unbrauchbar ({e}).",
    ),
    (
        "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et la lecture de ses {frames} frames a échoué ({e}).",
        "Segmentierung nicht lesbar: Der Server liefert ihre DICOM-Datei nicht ({cause}), und das Lesen ihrer {frames} Frames ist fehlgeschlagen ({e}).",
    ),
    (
        "Segmentation déjà chargée : « {name} ».",
        "Segmentierung bereits geladen: „{name}“.",
    ),
    (
        "{n} mesure(s) enregistrée(s) sur le PACS en DICOM SR{note}.",
        "{n} Messung(en) im PACS als DICOM SR gespeichert{note}.",
    ),
    ("aucune mesure enregistrable", "keine Messung speicherbar"),
    (
        "{n} mesure(s) non incluse(s) : {why}",
        "{n} Messung(en) nicht enthalten: {why}",
    ),
    ("série non ouverte", "Serie nicht geöffnet"),
    ("non placée", "nicht platziert"),
    (
        "série sans repère patient",
        "Serie ohne Patienten-Bezugssystem",
    ),
    ("forme invalide", "ungültige Form"),
    (
        "statistiques TEP non incluses : TEP non affichée",
        "PET-Statistiken nicht enthalten: PET nicht angezeigt",
    ),
    (
        "statistiques de dose non incluses : dose non affichée",
        "Dosisstatistiken nicht enthalten: Dosis nicht angezeigt",
    ),
    (
        "statistiques d'écart de dose non incluses : aucun concept DICOM ne les décrit",
        "Statistiken der Dosisabweichung nicht enthalten: kein DICOM-Konzept beschreibt sie",
    ),
    (
        "statistiques non incluses : plan MPR fermé",
        "Statistiken nicht enthalten: MPR-Ebene geschlossen",
    ),
    (
        "{n} non placée(s) : aucune image de l'étude ne les porte.",
        "{n} nicht platziert: kein Bild der Studie trägt sie.",
    ),
    (
        "non placée : aucune série de son repère patient dans l'étude",
        "nicht platziert: keine Serie ihres Patienten-Bezugssystems in der Studie",
    ),
    (
        "non placée : sur aucune coupe, et ses points ne forment pas un plan",
        "nicht platziert: auf keiner Schicht, und ihre Punkte bilden keine Ebene",
    ),
    (
        "non placée : hors des séries de son repère patient",
        "nicht platziert: außerhalb der Serien ihres Patienten-Bezugssystems",
    ),
    (
        "Enregistrement impossible : {e}",
        "Speichern fehlgeschlagen: {e}",
    ),
    ("{n} mesure(s) chargée(s).", "{n} Messung(en) geladen."),
    (
        "{n} mesure(s) chargée(s) ; {m} introuvable(s).",
        "{n} Messung(en) geladen; {m} nicht gefunden.",
    ),
    ("Chargement impossible : {e}", "Laden fehlgeschlagen: {e}"),
    (
        "{n} caractérisation(s) de segment chargée(s).",
        "{n} Segment-Charakterisierung(en) geladen.",
    ),
    (
        "MPR : aucune série dans le viewport actif.",
        "MPR: keine Serie im aktiven Viewport.",
    ),
    (
        "MPR : chargement des images…",
        "MPR: Bilder werden geladen…",
    ),
    ("MPR indisponible : {e}", "MPR nicht verfügbar: {e}"),
    (
        "MPR indisponible : {e} ; 3D seule.",
        "MPR nicht verfügbar: {e}; nur 3D.",
    ),
    // Segmentation workflows
    ("Workflow", "Workflow"),
    (
        "Segmentation libre (sans questionnaire)",
        "Freie Segmentierung (ohne Fragebogen)",
    ),
    (
        "Choisir le workflow à suivre pour segmenter la série active.",
        "Wählen Sie den Workflow für die Segmentierung der aktiven Serie.",
    ),
    (
        "Le workflow « {w} » ne s'applique pas aux séries {m}.",
        "Der Workflow „{w}“ gilt nicht für {m}-Serien.",
    ),
    (
        "{n} question(s) par segment, enregistrées en SR avec la SEG.",
        "{n} Frage(n) pro Segment, als SR mit der SEG gespeichert.",
    ),
    (
        "Segments nommés librement, exportés en SEG.",
        "Frei benannte Segmente, als SEG exportiert.",
    ),
    (
        "Fichier JSON contenant un characteristicOptionsList",
        "JSON-Datei mit einer characteristicOptionsList",
    ),
    ("Importer un workflow…", "Workflow importieren…"),
    ("{n} workflow(s) importé(s).", "{n} Workflow(s) importiert."),
    ("Import impossible : {e}", "Import fehlgeschlagen: {e}"),
    (
        "Retirer ce workflow importé de ce navigateur",
        "Diesen importierten Workflow aus diesem Browser entfernen",
    ),
    ("Retirer", "Entfernen"),
    ("Démarrer la segmentation", "Segmentierung starten"),
    ("Workflow suivi", "Gewählter Workflow"),
    (
        "Revenir au choix du workflow ; les segmentations sont conservées",
        "Zurück zur Workflow-Auswahl; die Segmentierungen bleiben erhalten",
    ),
    ("Changer", "Ändern"),
    // Structured report cell
    ("Sommaire", "Inhalt"),
    ("Document", "Dokument"),
    ("Arborescence", "Baum"),
    ("Chargement du rapport…", "Bericht wird geladen…"),
    ("Rapport illisible : {e}", "Unlesbarer Bericht: {e}"),
    ("série SR vide", "leere SR-Serie"),
    ("Rapport structuré", "Strukturierter Bericht"),
    ("Vérifié", "Verifiziert"),
    ("Non vérifié", "Nicht verifiziert"),
    ("Complet", "Vollständig"),
    ("Partiel", "Teilweise"),
    ("Région ({shape})", "Region ({shape})"),
    ("Image", "Bild"),
    ("Segment {n}", "Segment {n}"),
    ("Point 3D", "3D-Punkt"),
    ("point", "Punkt"),
    ("points", "Punkte"),
    ("polyligne", "Polylinie"),
    ("polygone", "Polygon"),
    ("cercle", "Kreis"),
    ("ellipse", "Ellipse"),
    ("forme", "Form"),
    ("Annotations", "Annotationen"),
    ("Objet DICOM", "DICOM-Objekt"),
    ("voir {id}", "siehe {id}"),
    ("Aucune section", "Kein Abschnitt"),
    ("Replier", "Einklappen"),
    ("Déplier", "Ausklappen"),
    ("Instance du rapport", "Berichtsinstanz"),
    ("Instance {n}", "Instanz {n}"),
    ("Référence hors de l'étude", "Referenz außerhalb der Studie"),
    (
        "Image introuvable dans l'étude",
        "Bild in der Studie nicht gefunden",
    ),
    (
        "Segmentation introuvable dans l'étude",
        "Segmentierung in der Studie nicht gefunden",
    ),
    ("{n} coupes TEP illisibles", "{n} unlesbare PET-Schichten"),
    (
        "la série ne se charge pas",
        "die Serie lässt sich nicht laden",
    ),
    ("TEP affichée seule : {e}", "PET allein angezeigt: {e}"),
    (
        "La TEP n'a pas de repère patient : TEP affichée seule",
        "Die PET hat kein Bezugssystem: PET allein angezeigt",
    ),
    (
        "Aucune série anatomique dans le repère de la TEP : TEP affichée seule",
        "Keine anatomische Serie im Bezugssystem der PET: PET allein angezeigt",
    ),
    ("Poids", "Gewicht"),
    ("Dose injectée", "Injizierte Dosis"),
    ("Délai depuis l'injection", "Zeit seit Injektion"),
    ("heure de la série", "Serienzeit"),
    (
        "heure d'acquisition GE (privée)",
        "GE-Aufnahmezeit (privat)",
    ),
    ("première acquisition", "erste Aufnahme"),
    ("Heure de référence", "Referenzzeit"),
    ("Radiopharmaceutique", "Radiopharmakon"),
    (
        "Images non corrigées de l'atténuation",
        "Bilder nicht schwächungskorrigiert",
    ),
    (
        "Images non corrigées de la décroissance",
        "Bilder nicht zerfallskorrigiert",
    ),
    (
        "Unités {u} non convertibles en SUV",
        "Einheiten {u} nicht in SUV umrechenbar",
    ),
    ("Poids du patient absent", "Patientengewicht fehlt"),
    (
        "Poids du patient invraisemblable ({w} kg)",
        "Unplausibles Patientengewicht ({w} kg)",
    ),
    ("Dose injectée absente", "Injizierte Dosis fehlt"),
    (
        "Dose injectée invraisemblable ({d} Bq)",
        "Unplausible injizierte Dosis ({d} Bq)",
    ),
    (
        "Demi-vie du radionucléide absente",
        "Halbwertszeit des Radionuklids fehlt",
    ),
    ("Heure d'injection absente", "Injektionszeit fehlt"),
    ("Heure d'acquisition absente", "Aufnahmezeit fehlt"),
    (
        "Injection postérieure à l'acquisition",
        "Injektion nach der Aufnahme",
    ),
    (
        "Acquisition plus de 24 h après l'injection ({h} h)",
        "Aufnahme mehr als 24 h nach der Injektion ({h} h)",
    ),
    (
        "TEP max {max} · moy {mean} {u}",
        "PET max {max} · Mittel {mean} {u}",
    ),
    ("TEP", "PET"),
    ("Fer chaud", "Hot Iron"),
    ("Arc-en-ciel", "Regenbogen"),
    ("Gris", "Grau"),
    ("Gris inversé", "Grau invertiert"),
    ("Aucune", "Keine"),
    ("Table de couleurs", "Farbtabelle"),
    ("Carte de valeurs", "Wertekarte"),
    ("Couleurs", "Farben"),
    ("Min", "Min"),
    ("Max", "Max"),
    ("Fenêtre", "Fenster"),
    ("Borne basse", "Untergrenze"),
    ("Borne haute", "Obergrenze"),
    (
        "Chargement de la TEP : {n} / {t}",
        "PET wird geladen: {n} / {t}",
    ),
    ("TEP indisponible : {e}", "PET nicht verfügbar: {e}"),
    ("SUV indisponible : {r}", "SUV nicht verfügbar: {r}"),
    ("Valeurs en {u}", "Werte in {u}"),
    ("TEP : chargement {p} %", "PET: Laden {p} %"),
    ("TEP absente de cette coupe", "Keine PET auf dieser Schicht"),
    ("{i} images", "{i} Bilder"),
    ("Série {n}", "Serie {n}"),
    // RT Structure Sets
    ("RT Struct", "RT Struct"),
    ("Replier le panneau", "Bereich einklappen"),
    ("Déplier le panneau", "Bereich ausklappen"),
    (
        "Glisser pour changer la largeur du panneau (double-clic : largeur par défaut)",
        "Ziehen, um die Breite des Bereichs zu ändern (Doppelklick: Standardbreite)",
    ),
    ("Structures RT", "RT-Strukturen"),
    ("Structure set", "Strukturset"),
    ("Série RTSTRUCT vide", "Leere RTSTRUCT-Serie"),
    ("RTSTRUCT illisible : {e}", "Unlesbares RTSTRUCT: {e}"),
    (
        "RTSTRUCT indisponible : {e}",
        "RTSTRUCT nicht verfügbar: {e}",
    ),
    (
        "Instances du RTSTRUCT indisponibles : {e}",
        "RTSTRUCT-Instanzen nicht verfügbar: {e}",
    ),
    (
        "Structures chargées : « {name} », {n} structure(s) affichable(s) sur {total}.",
        "Strukturen geladen: „{name}“, {n} von {total} Struktur(en) darstellbar.",
    ),
    (
        "Structures RT : glisser vers un viewport ou double-cliquer pour les voir sur leur série",
        "RT-Strukturen: in einen Viewport ziehen oder doppelklicken, um sie auf ihrer Serie anzuzeigen",
    ),
    (
        "Structure dans un autre repère que la série",
        "Struktur in einem anderen Bezugssystem als die Serie",
    ),
    ("Structure sans contour", "Struktur ohne Konturen"),
    ("Contours non pris en charge", "Nicht unterstützte Konturen"),
    ("série de référence", "Referenzserie"),
    ("série n° {n}", "Serie Nr. {n}"),
    (
        "sur la {on}, pas dans la case active",
        "auf der {on}, nicht in der aktiven Zelle",
    ),
    ("Instance du structure set", "Strukturset-Instanz"),
    ("Aller à la structure", "Zur Struktur springen"),
    ("Masquer la structure", "Struktur ausblenden"),
    ("Tout montrer", "Alle einblenden"),
    ("Tout masquer", "Alle ausblenden"),
    ("Niveau sur chaque ligne", "Wert an jeder Linie"),
    ("Afficher la structure", "Struktur einblenden"),
    ("Retirer ce structure set", "Dieses Strukturset entfernen"),
    (
        "Aucun RTSTRUCT chargé : double-cliquer une série RTSTRUCT.",
        "Kein RTSTRUCT geladen: Doppelklicken Sie auf eine RTSTRUCT-Serie.",
    ),
    (
        "Aucune dose ne peut être superposée à la série de la case active : double-cliquer une série RTDOSE pour l'ouvrir.",
        "Keine Dosis kann über die Serie der aktiven Zelle gelegt werden: Doppelklicken Sie auf eine RTDOSE-Serie, um sie zu öffnen.",
    ),
    (
        "Aucune TEP ne peut être fusionnée sur la série de la case active : double-cliquer une série TEP pour l'ouvrir.",
        "Keine PET kann mit der Serie der aktiven Zelle fusioniert werden: Doppelklicken Sie auf eine PET-Serie, um sie zu öffnen.",
    ),
    (
        "La case active ne montre pas de série d'images.",
        "Die aktive Zelle zeigt keine Bildserie.",
    ),
    ("Remplissage", "Füllung"),
    ("{n} avis", "{n} Hinweis(e)"),
    (
        "Structure {roi} : contour {n} illisible, ignoré",
        "Struktur {roi}: Kontur {n} unlesbar, übersprungen",
    ),
    (
        "Structure {roi} : nombre de points du contour {n} incohérent",
        "Struktur {roi}: inkonsistente Punktanzahl in Kontur {n}",
    ),
    (
        "Structure {roi} : aucun contour",
        "Struktur {roi}: keine Kontur",
    ),
    (
        "Contours d'une structure {roi} non déclarée, ignorés",
        "Konturen einer nicht deklarierten Struktur {roi}, übersprungen",
    ),
    (
        "Structure {roi} : contours {kind} non affichés",
        "Struktur {roi}: Konturen vom Typ {kind} nicht dargestellt",
    ),
    (
        "Structure {roi} : contour {n} non plan, ignoré",
        "Struktur {roi}: Kontur {n} nicht planar, übersprungen",
    ),
    (
        "La série de référence du RTSTRUCT n'est pas dans l'étude",
        "Die Referenzserie des RTSTRUCT ist nicht in der Studie",
    ),
    (
        "Le RTSTRUCT n'a ni série de référence ni repère",
        "Das RTSTRUCT hat weder Referenzserie noch Bezugssystem",
    ),
    (
        "Aucune série d'images dans le repère du RTSTRUCT",
        "Keine Bildserie im Bezugssystem des RTSTRUCT",
    ),
    ("{n} plans de dose illisibles", "{n} unlesbare Dosisebenen"),
    ("% de la référence", "% der Referenz"),
    (
        "Aucune série anatomique dans le repère de la dose : dose affichée seule",
        "Keine anatomische Serie im Bezugssystem der Dosis: Dosis allein angezeigt",
    ),
    ("Auto", "Auto"),
    ("Basse dose", "Niedrige Dosis"),
    ("Carte", "Colorwash"),
    ("curiethérapie", "Brachytherapie"),
    ("Dose : lecture du plan…", "Dosis: Plan wird gelesen…"),
    ("Dose : chargement {p} %", "Dosis: Laden {p} %"),
    (
        "Chargement de la dose : {n} / {t}",
        "Dosis wird geladen: {n} / {t}",
    ),
    (
        "Dose absente de cette coupe",
        "Keine Dosis auf dieser Schicht",
    ),
    ("Dose affichée seule : {e}", "Dosis allein angezeigt: {e}"),
    ("dose d'un faisceau", "Dosis eines Feldes"),
    ("Dose de référence (Gy)", "Referenzdosis (Gy)"),
    ("Dose indisponible : {e}", "Dosis nicht verfügbar: {e}"),
    ("dose relative", "relative Dosis"),
    (
        "plus grand écart de la carte, en valeur absolue",
        "größte Abweichung der Karte, im Betrag",
    ),
    ("physique", "physikalisch"),
    (
        "effective (pondérée biologiquement)",
        "effektiv (biologisch gewichtet)",
    ),
    ("écart de dose (ERROR)", "Dosisabweichung (ERROR)"),
    ("effective", "effektiv"),
    ("écart", "Abweichung"),
    ("non précisé", "nicht angegeben"),
    (
        "Écart min {a} {u} · max {b} {u} · moy {c} {u}",
        "Abweichung min {a} {u} · max {b} {u} · Mittel {c} {u}",
    ),
    ("Écart", "Abweichung"),
    ("Bleu – rouge (écart)", "Blau – Rot (Abweichung)"),
    ("Carte d'écart de dose", "Dosisabweichungskarte"),
    (
        "Différence signée entre deux doses (Dose Type ERROR), pas une dose délivrée : ni prescription, ni analyse dose-volume.",
        "Vorzeichenbehaftete Differenz zweier Dosen (Dose Type ERROR), keine applizierte Dosis: keine Verschreibung, keine Dosis-Volumen-Analyse.",
    ),
    ("sous-dosage", "Unterdosierung"),
    ("surdosage", "Überdosierung"),
    ("Masquer |écart| ≤", "|Abweichung| ausblenden ≤"),
    ("Écart masqué", "Ausgeblendete Abweichung"),
    (
        "En 3D, la MIP d'un écart ne montre que les surdosages ; les isosurfaces montrent les deux signes.",
        "In 3D zeigt die MIP einer Abweichung nur die Überdosierungen; die Isoflächen zeigen beide Vorzeichen.",
    ),
    ("Écart min / max", "Abweichung min / max"),
    (
        "Pas de dose par structure ni d'HDV calculé sur une carte d'écart de dose.",
        "Keine Dosis pro Struktur und kein berechnetes DVH auf einer Dosisabweichungskarte.",
    ),
    ("dose vide", "leere Dosis"),
    ("Dose", "Dosis"),
    ("en attente de la dose", "warte auf die Dosis"),
    ("Entrée pour ajouter", "Eingabetaste zum Hinzufügen"),
    ("faisceau", "Feld"),
    ("fraction", "Fraktion"),
    ("Grille", "Raster"),
    ("Haute dose", "Hohe Dosis"),
    ("Instance", "Instanz"),
    ("Isodoses", "Isodosen"),
    (
        "La dose n'a pas de repère patient : dose affichée seule",
        "Die Dosis hat kein Bezugssystem: Dosis allein angezeigt",
    ),
    (
        "la dose ne cite pas de plan",
        "die Dosis verweist auf keinen Plan",
    ),
    (
        "le plan ne donne pas de prescription",
        "der Plan enthält keine Verschreibung",
    ),
    ("lecture du plan…", "Plan wird gelesen…"),
    ("Maximum", "Maximum"),
    ("maximum de la dose ({w})", "Dosismaximum ({w})"),
    (
        "nombre de fractions inconnu",
        "Anzahl der Fraktionen unbekannt",
    ),
    ("Nouveau niveau", "Neue Stufe"),
    ("plan d'une autre dose", "Plan einer anderen Dosis"),
    ("plan illisible : {e}", "unlesbarer Plan: {e}"),
    ("plan introuvable", "Plan nicht gefunden"),
    ("plan", "Plan"),
    ("plusieurs plans", "mehrere Pläne"),
    ("point de contrôle", "Kontrollpunkt"),
    (
        "prescription du plan « {p} »",
        "Verschreibung des Plans „{p}“",
    ),
    (
        "prescription par fraction du plan « {p} »",
        "Verschreibung pro Fraktion des Plans „{p}“",
    ),
    (
        "Prescriptions du plan : {l}",
        "Verschreibungen des Plans: {l}",
    ),
    ("Réf. {v} {u}", "Ref. {v} {u}"),
    ("Référence", "Referenz"),
    ("Retirer le niveau", "Stufe entfernen"),
    ("saisie", "eingegeben"),
    ("Série RTDOSE sans dose", "RTDOSE-Serie ohne Dosis"),
    ("Seuil bas", "Unterer Schwellenwert"),
    ("sommation {s}", "Summation {s}"),
    ("Sommation", "Summation"),
    ("Standard", "Standard"),
    ("Type", "Typ"),
    ("Unité", "Einheit"),
    ("Unités", "Einheiten"),
    // Session of 2026-11-06.
    ("Copier", "Kopieren"),
    ("Copié", "Kopiert"),
    (
        "Aucune segmentation sur la série active.",
        "Keine Segmentierung auf der aktiven Serie.",
    ),
    (
        "Les segmentations, structures RT, TEP et mesures de l'étude apparaîtront ici.",
        "Segmentierungen, RT-Strukturen, PET und Messungen der Studie erscheinen hier.",
    ),
    (
        "Retirer cette segmentation",
        "Diese Segmentierung entfernen",
    ),
    ("Retirer la segmentation", "Segmentierung entfernen"),
    ("Retirer le structure set", "Strukturset entfernen"),
    ("Supprimer la segmentation", "Segmentierung löschen"),
    (
        "Retirer « {name} » de l'affichage ? Elle reste sur le PACS : un double-clic sur sa série la recharge.",
        "„{name}“ aus der Anzeige entfernen? Sie bleibt im PACS: Ein Doppelklick auf ihre Serie lädt sie erneut.",
    ),
    (
        "Retirer « {name} » ? Ce qui n'a pas été enregistré sur le PACS sera perdu.",
        "„{name}“ entfernen? Was nicht im PACS gespeichert wurde, geht verloren.",
    ),
    (
        "Retirer « {name} » de l'affichage ? Il reste sur le PACS : un double-clic sur sa série le recharge.",
        "„{name}“ aus der Anzeige entfernen? Es bleibt im PACS: Ein Doppelklick auf seine Serie lädt es erneut.",
    ),
    ("Outil de recherche uniquement", "Nur für Forschungszwecke"),
    (
        "OxideViewer n'est pas un dispositif médical : il n'a ni marquage CE ni aucune autre certification ou autorisation (FDA, UKCA…), et ne doit pas servir au diagnostic, au traitement ni à aucune décision clinique.",
        "OxideViewer ist kein Medizinprodukt: Es hat weder eine CE-Kennzeichnung noch eine andere Zertifizierung oder Zulassung (FDA, UKCA…) und darf nicht für Diagnose, Behandlung oder klinische Entscheidungen verwendet werden.",
    ),
    (
        "Il ne doit être utilisé qu'à des fins de recherche.",
        "Es darf nur zu Forschungszwecken verwendet werden.",
    ),
    ("J'ai compris", "Verstanden"),
    ("Créer", "Erstellen"),
    (
        "Guide et éditeur de workflow sans code, dans un nouvel onglet : créer le fichier JSON à importer",
        "Workflow-Anleitung und No-Code-Editor in einem neuen Tab: die zu importierende JSON-Datei erstellen",
    ),
    // Encapsulated documents (DOC)
    ("Document PDF", "PDF-Dokument"),
    ("Document CDA (HL7)", "CDA-Dokument (HL7)"),
    ("Modèle 3D STL", "STL-3D-Modell"),
    ("Modèle 3D OBJ", "OBJ-3D-Modell"),
    ("Matériaux 3D MTL", "MTL-3D-Materialien"),
    ("Page précédente", "Vorherige Seite"),
    ("Page {n} / {total}", "Seite {n} / {total}"),
    ("Page suivante", "Nächste Seite"),
    ("Zoom arrière", "Verkleinern"),
    ("Zoom avant", "Vergrößern"),
    ("Ajuster à la largeur", "An Breite anpassen"),
    ("Page entière", "Ganze Seite"),
    ("Instance du document", "Dokumentinstanz"),
    (
        "Enregistrer le document sur cet ordinateur",
        "Dokument auf diesem Computer speichern",
    ),
    ("Page illisible", "Unlesbare Seite"),
    (
        "Ce document ne se met pas en page ici : en voici le texte.",
        "Dieses Dokument wird hier nicht gesetzt: Hier ist sein Text.",
    ),
    (
        "Ce type de document ne s'affiche pas dans la visionneuse.",
        "Diese Art von Dokument kann im Viewer nicht angezeigt werden.",
    ),
    ("Document illisible : {e}", "Unlesbares Dokument: {e}"),
    ("Chargement du document…", "Dokument wird geladen…"),
    ("Ouverture du PDF…", "PDF wird geöffnet…"),
    ("PDF non affiché : {e}", "PDF nicht angezeigt: {e}"),
    ("série de documents vide", "leere Dokumentserie"),
    (
        "Document : glisser vers un viewport ou double-cliquer pour le lire",
        "Dokument: in einen Viewport ziehen oder doppelklicken, um es zu lesen",
    ),
    // 3D volume rendering
    (
        "3D réservée aux séries CT et IRM.",
        "3D ist CT- und MR-Serien vorbehalten.",
    ),
    (
        "3D indisponible : IRM sans signal.",
        "3D nicht verfügbar: MR ohne Signal.",
    ),
    (
        "3D indisponible : valeurs hors de la plage de la 3D.",
        "3D nicht verfügbar: Werte außerhalb des Bereichs der 3D.",
    ),
    (
        "3D indisponible pour une lame de microscopie.",
        "3D ist für einen Mikroskopie-Objektträger nicht verfügbar.",
    ),
    (
        "3D indisponible pour une série de repérage (LOCALIZER).",
        "3D ist für eine Übersichtsserie (LOCALIZER) nicht verfügbar.",
    ),
    ("3D indisponible : {e}", "3D nicht verfügbar: {e}"),
    (
        "mémoire graphique insuffisante",
        "nicht genügend Grafikspeicher",
    ),
    (
        "volume trop grand pour la carte graphique",
        "Volumen zu groß für die Grafikkarte",
    ),
    ("{n} coupes CT illisibles", "{n} unlesbare CT-Schichten"),
    ("{n} coupes illisibles", "{n} unlesbare Schichten"),
    ("Ouvrir la 3D", "3D öffnen"),
    ("3D", "3D"),
    ("MPR + 3D", "MPR + 3D"),
    (
        "Axial, coronal, sagittal et 3D, liés par le réticule",
        "Axial, koronal, sagittal und 3D, durch das Fadenkreuz verbunden",
    ),
    ("2D", "2D"),
    (
        "Revenir aux coupes 2D de la série",
        "Zurück zu den 2D-Schichten der Serie",
    ),
    (
        "3D : aucune série dans le viewport actif.",
        "3D: keine Serie im aktiven Viewport.",
    ),
    (
        "3D : aucune CT dans le repère de la TEP.",
        "3D: keine CT-Serie im Bezugssystem der PET.",
    ),
    ("Os", "Knochen"),
    ("Peau", "Haut"),
    ("Tissus mous", "Weichteile"),
    ("Muscles et os", "Muskeln und Knochen"),
    ("Angiographie", "Angiographie"),
    ("Poumon", "Lunge"),
    ("IRM volume", "MR-Volumen"),
    ("IRM surface", "MR-Oberfläche"),
    ("IRM hypersignaux", "MR-Hyperintensitäten"),
    (
        "Volume réduit : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm",
        "Reduziertes Volumen: {c} × {r} × {s}, Voxel von {x} × {y} × {z} mm",
    ),
    ("Vue antérieure", "Ansicht von vorn"),
    ("Vue postérieure", "Ansicht von hinten"),
    ("Vue droite", "Ansicht von rechts"),
    ("Vue gauche", "Ansicht von links"),
    ("Vue de la tête", "Ansicht vom Kopf"),
    ("Vue des pieds", "Ansicht von den Füßen"),
    ("Préréglage de rendu", "Darstellungsvorgabe"),
    ("Vues standard", "Standardansichten"),
    ("Mode", "Modus"),
    ("Composite", "Komposit"),
    ("Décalage", "Verschiebung"),
    (
        "Décalage : seuil d'atténuation (HU)",
        "Verschiebung: Schwächungsschwelle (HU)",
    ),
    ("Fenêtre en mm d'eau", "Fenster in mm Wasser"),
    ("Ombrage", "Schattierung"),
    ("Qualité", "Qualität"),
    ("Rapide", "Schnell"),
    ("Normale", "Normal"),
    ("Fine", "Fein"),
    ("Rognage", "Beschneiden"),
    ("Minimum", "Minimum"),
    ("Réinitialiser la vue", "Ansicht zurücksetzen"),
    ("Réinitialiser les réglages", "Einstellungen zurücksetzen"),
    ("Préparation de la 3D… {p} %", "3D wird vorbereitet… {p} %"),
    ("Chargement du volume…", "Volumen wird geladen…"),
    ("Chargement en cours…", "Wird geladen…"),
    ("SUVmoy", "SUVmittel"),
    ("Max / moy.", "Max. / Mittel"),
    (
        "SUVmoy × volume (TLG pour le FDG)",
        "SUVmittel × Volumen (TLG bei FDG)",
    ),
    ("Activité lésionnelle totale", "Gesamtläsionsaktivität"),
    ("Activité", "Aktivität"),
    (
        "Part de l'activité injectée",
        "Anteil der injizierten Aktivität",
    ),
    ("Dose absorbée estimée", "Geschätzte Energiedosis"),
    ("{n} (détecté)", "{n} (erkannt)"),
    ("Non reconnu", "Nicht erkannt"),
    ("Demi-vie physique", "Physikalische Halbwertszeit"),
    ("Injection → série", "Injektion → Serie"),
    ("Demi-vie effective", "Effektive Halbwertszeit"),
    (
        "Par défaut pour {tracer} : {h} h (rétention lésionnelle typique).",
        "Standard für {tracer}: {h} h (typische Läsionsretention).",
    ),
    (
        "Par défaut pour {tracer} : aucune élimination biologique (piégeage).",
        "Standard für {tracer}: keine biologische Ausscheidung (Retention).",
    ),
    (
        "Traceur non reconnu : aucune élimination biologique par défaut.",
        "Tracer nicht erkannt: standardmäßig keine biologische Ausscheidung.",
    ),
    (
        "Pas d'estimation de dose : images en {u}, il faut des Bq/ml.",
        "Keine Dosisschätzung: Bilder in {u}, Bq/ml erforderlich.",
    ),
    (
        "Pas d'estimation de dose : heure d'injection inconnue.",
        "Keine Dosisschätzung: Injektionszeit unbekannt.",
    ),
    (
        "Pas d'estimation de dose : radionucléide non reconnu, choisissez-le.",
        "Keine Dosisschätzung: Radionuklid nicht erkannt, bitte auswählen.",
    ),
    (
        "Estimation de la dose absorbée",
        "Schätzung der Energiedosis",
    ),
    ("Radionucléide", "Radionuklid"),
    ("Demi-vie biologique (h)", "Biologische Halbwertszeit (h)"),
    ("Revenir à la valeur par défaut", "Zurück zum Standardwert"),
    ("Défaut", "Standard"),
    ("Masse volumique (g/ml)", "Dichte (g/ml)"),
    (
        "Estimation indicative, pas pour un usage clinique : fixation croissant linéairement de l'injection au début de la série, puis décroissance mono-exponentielle (demi-vie effective), énergie des émissions non pénétrantes déposée sur place (ni photons ni irradiation croisée), masse = volume × masse volumique.",
        "Orientierende Schätzung, nicht für den klinischen Einsatz: von der Injektion bis zum Serienbeginn linear ansteigende Aufnahme, dann monoexponentielle Ausscheidung (effektive Halbwertszeit), Energie der nicht durchdringenden Emissionen lokal deponiert (weder Photonen noch Kreuzbestrahlung), Masse = Volumen × Dichte.",
    ),
    (
        "Valeurs en attente : images de la TEP en cours de chargement…",
        "Werte ausstehend: PET-Bilder werden geladen…",
    ),
    (
        "Activité dans les segments (TEP)",
        "Aktivität in den Segmenten (PET)",
    ),
    ("Calcul en cours…", "Wird berechnet…"),
    (
        "Chargement et calcul en cours…",
        "Wird geladen und berechnet…",
    ),
    (
        "Chargement du volume : {n} / {total} images",
        "Volumen wird geladen: {n} / {total} Bilder",
    ),
    (
        "TEP : chargement {n} / {total} images",
        "PET: Laden {n} / {total} Bilder",
    ),
    (
        "Préparation de la TEP… {p} %",
        "PET wird vorbereitet… {p} %",
    ),
    (
        "TEP réduite : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm ; SUV max moyenné",
        "Reduzierte PET: {c} × {r} × {s}, Voxel von {x} × {y} × {z} mm; SUVmax gemittelt",
    ),
    (
        "Surfaces réduites : {list}",
        "Reduzierte Oberflächen: {list}",
    ),
    (
        "{names} en voxels de {x} × {y} × {z} mm",
        "{names} in Voxeln von {x} × {y} × {z} mm",
    ),
    ("{first} ; {next}", "{first}; {next}"),
    ("Rendu 3D", "3D-Darstellung"),
    ("Rendu", "Darstellung"),
    ("MIP", "MIP"),
    ("Volume", "Volumen"),
    ("Seuil des foyers", "Herdschwelle"),
    ("Seuil par défaut", "Standardschwelle"),
    ("Par défaut", "Standard"),
    (
        "Double-clic : foyer au-dessus du seuil, sinon la CT.",
        "Doppelklick: der Herd über der Schwelle, sonst die CT.",
    ),
    (
        "Double-clic : foyer au-dessus du seuil, sinon l'IRM.",
        "Doppelklick: der Herd über der Schwelle, sonst die MRT.",
    ),
    (
        "SUV indisponible : seuil par défaut à {p} % de la fenêtre ({u}).",
        "SUV nicht verfügbar: Standardschwelle bei {p} % des Fensters ({u}).",
    ),
    (
        "Le rognage s'applique aussi à la TEP.",
        "Das Zuschneiden gilt auch für die PET.",
    ),
    (
        "Une seule carte en 3D : la dose est retirée (onglet « Dose » pour la montrer à la place de la TEP).",
        "Nur eine Karte in 3D: Die Dosis wird entfernt (der Reiter „Dosis“ zeigt sie anstelle der PET).",
    ),
    (
        "1 objet non montré en 3D (16 au plus)",
        "1 Objekt nicht in 3D gezeigt (höchstens 16)",
    ),
    (
        "1 objet non montré en 3D (16 au plus, dont 4 pour la couche éditée)",
        "1 Objekt nicht in 3D gezeigt (höchstens 16, davon 4 für die bearbeitete Ebene)",
    ),
    (
        "{n} objets non montrés en 3D (16 au plus)",
        "{n} Objekte nicht in 3D gezeigt (höchstens 16)",
    ),
    (
        "{n} objets non montrés en 3D (16 au plus, dont 4 pour la couche éditée)",
        "{n} Objekte nicht in 3D gezeigt (höchstens 16, davon 4 für die bearbeitete Ebene)",
    ),
    (
        "Surfaces : préparation {p} %",
        "Oberflächen: Vorbereitung {p} %",
    ),
    (
        "Préparation des surfaces… {p} %",
        "Oberflächen werden vorbereitet… {p} %",
    ),
    (
        "Surfaces indisponibles : {e}",
        "Oberflächen nicht verfügbar: {e}",
    ),
    ("Pointé : {name}", "Ausgewählt: {name}"),
    ("Surfaces", "Oberflächen"),
    ("Afficher les surfaces", "Oberflächen anzeigen"),
    ("Opacité des surfaces", "Deckkraft der Oberflächen"),
    (
        "EXTERNAL : quart de l'opacité",
        "EXTERNAL: ein Viertel der Deckkraft",
    ),
    ("non montrée (16 au plus)", "nicht angezeigt (höchstens 16)"),
    (
        "1 plan oblique non montré",
        "1 schräge Ebene nicht angezeigt",
    ),
    (
        "{n} plans obliques non montrés",
        "{n} schräge Ebenen nicht angezeigt",
    ),
    (
        "Aucune surface : chargez un RTSTRUCT ou une SEG de cette CT.",
        "Keine Oberfläche: ein RTSTRUCT oder eine SEG dieses CT laden.",
    ),
    (
        "Aucune surface : chargez un RTSTRUCT ou une SEG de cette IRM.",
        "Keine Oberfläche: ein RTSTRUCT oder eine SEG dieser MRT laden.",
    ),
    (
        "Double-clic : surface d'entrée d'une structure ou d'un segment, sinon la CT.",
        "Doppelklick: Eintrittsfläche einer Struktur oder eines Segments, sonst das CT.",
    ),
    (
        "Double-clic : surface d'entrée d'une structure ou d'un segment, sinon l'IRM.",
        "Doppelklick: Eintrittsfläche einer Struktur oder eines Segments, sonst die MRT.",
    ),
    (
        "Le rognage s'applique aussi aux surfaces.",
        "Das Zuschneiden gilt auch für die Oberflächen.",
    ),
    (
        "Le rognage s'applique aussi à la TEP et aux surfaces.",
        "Das Zuschneiden gilt auch für die PET und die Oberflächen.",
    ),
    (
        "Non montrée en 3D (16 objets au plus)",
        "In 3D nicht angezeigt (höchstens 16 Objekte)",
    ),
    (
        "Non montré en 3D (16 objets au plus)",
        "In 3D nicht angezeigt (höchstens 16 Objekte)",
    ),
    (
        "Le rognage s'applique aussi à la dose.",
        "Das Zuschneiden gilt auch für die Dosis.",
    ),
    (
        "Le rognage s'applique aussi à la dose et aux surfaces.",
        "Das Zuschneiden gilt auch für die Dosis und die Oberflächen.",
    ),
    (
        "1 niveau non montré en 3D (8 au plus)",
        "1 Stufe in 3D nicht angezeigt (höchstens 8)",
    ),
    (
        "{n} niveaux non montrés en 3D (8 au plus)",
        "{n} Stufen in 3D nicht angezeigt (höchstens 8)",
    ),
    (
        "Dose réduite : {c} × {r} × {s}, voxels de {x} × {y} × {z} mm ; maximum moyenné",
        "Reduzierte Dosis: {c} × {r} × {s}, Voxel von {x} × {y} × {z} mm; Maximum gemittelt",
    ),
    (
        "Dose : chargement {n} / {total} images",
        "Dosis: Laden {n} / {total} Bilder",
    ),
    (
        "Préparation de la dose… {p} %",
        "Dosis wird vorbereitet… {p} %",
    ),
    ("Lavis (MIP)", "Colorwash (MIP)"),
    ("Isosurfaces", "Isoflächen"),
    (
        "Une seule carte en 3D : la TEP est retirée (onglet « TEP » pour la montrer à la place de la dose).",
        "Nur eine Karte in 3D: Die PET wird entfernt (der Reiter „PET“ zeigt sie anstelle der Dosis).",
    ),
    (
        "3D : aucune CT dans le repère de la dose.",
        "3D: keine CT-Serie im Bezugssystem der Dosis.",
    ),
    (
        "Choisir une TEP remplace la dose (une seule carte en 3D).",
        "Eine PET zu wählen ersetzt die Dosis (nur eine Karte in 3D).",
    ),
    // Reading draft (BF-19)
    (
        "Brouillon du {date} à {heure} : {n} couche(s), {m} mesure(s)",
        "Entwurf vom {date} um {heure}: {n} Ebene(n), {m} Messung(en)",
    ),
    (
        " — non enregistré sur le PACS, gardé dans ce navigateur.",
        " — nicht im PACS gespeichert, in diesem Browser aufbewahrt.",
    ),
    (
        "Remettre les segmentations, les mesures et les images clés de ce brouillon",
        "Die Segmentierungen, Messungen und Schlüsselbilder dieses Entwurfs wiederherstellen",
    ),
    (
        "Brouillon du {date} à {heure} : {n} couche(s), {m} mesure(s), {k} image(s) clé(s)",
        "Entwurf vom {date} um {heure}: {n} Ebene(n), {m} Messung(en), {k} Schlüsselbild(er)",
    ),
    ("Reprendre", "Wiederherstellen"),
    (
        "Effacer ce brouillon de ce navigateur",
        "Diesen Entwurf aus diesem Browser löschen",
    ),
    ("Ignorer", "Verwerfen"),
    (
        "{n} couche(s) du brouillon écartée(s) : la série n'a plus les mêmes images.",
        "{n} Ebene(n) des Entwurfs ausgelassen: die Serie hat nicht mehr dieselben Bilder.",
    ),
    (
        "{n} couche(s) du brouillon illisible(s), écartée(s).",
        "{n} unlesbare Ebene(n) des Entwurfs ausgelassen.",
    ),
    (
        "Brouillon non enregistré dans ce navigateur ({e}) : enregistrer le travail sur le PACS avant de fermer l'onglet.",
        "Entwurf nicht in diesem Browser gespeichert ({e}): die Arbeit vor dem Schließen des Tabs im PACS speichern.",
    ),
    (
        "brouillon impossible à écrire",
        "Entwurf kann nicht geschrieben werden",
    ),
    (
        "Travail non enregistré sur le PACS",
        "Arbeit nicht im PACS gespeichert",
    ),
    (
        "Valeurs en attente : {n} coupe(s) à décoder avant d'écrire le rapport…",
        "Werte ausstehend: {n} Schicht(en) vor dem Schreiben des Berichts zu dekodieren…",
    ),
    (
        "Valeurs en attente : {n} coupe(s) des segments caractérisés non décodée(s), rapport non écrit ; réessayer une fois les images chargées.",
        "Werte ausstehend: {n} Schicht(en) der charakterisierten Segmente nicht dekodiert, Bericht nicht geschrieben; erneut versuchen, sobald die Bilder geladen sind.",
    ),
    (
        "Des segmentations, mesures, images clés ou zones ne sont pas enregistrées sur le PACS : quitter la visionneuse quand même ?",
        "Segmentierungen, Messungen, Schlüsselbilder oder Zonen sind nicht im PACS gespeichert: den Viewer trotzdem verlassen?",
    ),
    // Key images (BF-26)
    ("moyenne", "Mittelwert"),
    (
        "image centrale d'une épaisseur {mode} de {mm} mm",
        "zentrales Bild einer {mode}-Schicht von {mm} mm",
    ),
    ("Image d'intérêt", "Von Interesse"),
    ("Pour le compte rendu", "Für den Befund"),
    ("Pour l'enseignement", "Für die Lehre"),
    ("Pour la RCP", "Für das Tumorboard"),
    ("Pour la chirurgie", "Für die Chirurgie"),
    ("Pour le traitement", "Für die Therapie"),
    ("Pour la recherche", "Für die Forschung"),
    ("Pour le correspondant", "Für den Zuweiser"),
    ("Meilleure de la série", "Beste der Serie"),
    (
        "Image clé : aucune image affichée.",
        "Schlüsselbild: kein Bild angezeigt.",
    ),
    (
        "Image reconstruite : marquez une coupe native.",
        "Rekonstruiertes Bild: markieren Sie eine native Schicht.",
    ),
    (
        "Image clé indisponible sur une lame entière.",
        "Kein Schlüsselbild auf einem Ganzpräparat.",
    ),
    (
        "Vue 3D : marquez une coupe native.",
        "3D-Ansicht: markieren Sie eine native Schicht.",
    ),
    (
        "Image clé : aucune image dans un rapport ou un document.",
        "Schlüsselbild: kein Bild in einem Bericht oder Dokument.",
    ),
    ("Image clé : {titles}", "Schlüsselbild: {titles}"),
    ("Image clé", "Schlüsselbild"),
    ("hors de l'étude", "außerhalb der Studie"),
    ("introuvable", "nicht gefunden"),
    ("image source introuvable", "Quellbild nicht gefunden"),
    ("coupe {i}/{n}", "Schicht {i}/{n}"),
    ("frame {f}", "Frame {f}"),
    ("(série sans description)", "(Serie ohne Beschreibung)"),
    ("rejet", "Zurückweisung"),
    (
        "état de présentation absent de l'étude",
        "Präsentationszustand fehlt in der Studie",
    ),
    (
        "Montrée avec un état de présentation",
        "Mit einem Präsentationszustand angezeigt",
    ),
    ("Afficher l'image", "Bild anzeigen"),
    ("Titre de l'image clé", "Titel des Schlüsselbilds"),
    ("Images clés ({n})", "Schlüsselbilder ({n})"),
    ("Images clés", "Schlüsselbilder"),
    ("Titre pour K", "Titel für K"),
    ("Description (facultative)", "Beschreibung (optional)"),
    (
        "Aucune image clé : K marque l'image affichée.",
        "Kein Schlüsselbild: K markiert das angezeigte Bild.",
    ),
    (
        "Enregistre les images clés sur le PACS (DICOM KOS, un document par titre)",
        "Speichert die Schlüsselbilder im PACS (DICOM KOS, ein Dokument pro Titel)",
    ),
    ("Enregistrer les images clés", "Schlüsselbilder speichern"),
    (
        "Toutes les images clés sont enregistrées sur le PACS",
        "Alle Schlüsselbilder sind im PACS gespeichert",
    ),
    (
        "Télécharge les mêmes documents KOS, un fichier .dcm par titre",
        "Lädt dieselben KOS-Dokumente herunter, eine .dcm-Datei pro Titel",
    ),
    ("Image absente de la série.", "Bild fehlt in der Serie."),
    (
        "Aucune image clé à enregistrer{note}.",
        "Kein Schlüsselbild zu speichern{note}.",
    ),
    (
        "Échec : images clés refusées par le PACS (code {n}).",
        "Fehlgeschlagen: Schlüsselbilder vom PACS abgelehnt (Code {n}).",
    ),
    (
        "{n} image(s) clé(s) enregistrée(s) en {d} document(s) KOS{note}.",
        "{n} Schlüsselbild(er) in {d} KOS-Dokument(en) gespeichert{note}.",
    ),
    ("{n} déjà dans la liste", "{n} bereits in der Liste"),
    (
        "{n} hors de l'étude ou introuvable(s)",
        "{n} außerhalb der Studie oder nicht gefunden",
    ),
    (
        "{n} référence(s) non listée(s) (manifeste ou objets autres que des images)",
        "{n} Referenz(en) nicht aufgeführt (Manifest oder andere Objekte als Bilder)",
    ),
    (
        "{n} instance(s) illisible(s) ({e})",
        "{n} unlesbare Instanz(en) ({e})",
    ),
    (
        "{n} image(s) clé(s) lue(s) dans {d} document(s) KOS{note}.",
        "{n} Schlüsselbild(er) aus {d} KOS-Dokument(en) gelesen{note}.",
    ),
    (
        "{n} image(s) d'un titre hors CID 7010 non écrite(s)",
        "{n} Bild(er) mit einem Titel außerhalb von CID 7010 nicht geschrieben",
    ),
    (
        "{n} image(s) d'un titre de rejet non réécrite(s)",
        "{n} Bild(er) mit einem Ablehnungstitel nicht erneut geschrieben",
    ),
    (
        "{n} image(s) hors de l'étude ou introuvable(s) non écrite(s)",
        "{n} Bild(er) außerhalb der Studie oder nicht gefunden nicht geschrieben",
    ),
    (
        "aucune image de l'étude n'a pu être lue",
        "kein Bild der Studie konnte gelesen werden",
    ),
    ("série KO vide", "leere KO-Serie"),
    ("visionneuse fermée", "Viewer geschlossen"),
    (
        "Images clés : glisser vers un viewport ou double-cliquer pour les lire dans l'onglet « Mesures »",
        "Schlüsselbilder: in ein Ansichtsfenster ziehen oder doppelklicken, um sie in den Reiter « Messungen » zu lesen",
    ),
    // Waveforms (BF-13)
    ("Fréquence ventriculaire", "Ventrikelfrequenz"),
    ("Fréquence auriculaire", "Vorhoffrequenz"),
    ("Fréquence cardiaque", "Herzfrequenz"),
    ("Intervalle PR", "PR-Intervall"),
    ("Durée du QRS", "QRS-Dauer"),
    ("Intervalle QT", "QT-Intervall"),
    ("Intervalle QTc", "QTc-Intervall"),
    ("Intervalle QTc (Bazett)", "QTc-Intervall (Bazett)"),
    ("Intervalle QTc (Fridericia)", "QTc-Intervall (Fridericia)"),
    ("Intervalle QTc (Hodges)", "QTc-Intervall (Hodges)"),
    ("Intervalle QTc (Framingham)", "QTc-Intervall (Framingham)"),
    ("Intervalle RR", "RR-Intervall"),
    ("Intervalle PP", "PP-Intervall"),
    ("Axe de P", "P-Achse"),
    ("Axe du QRS", "QRS-Achse"),
    ("Axe de T", "T-Achse"),
    ("série de courbes vide", "leere Kurvenserie"),
    ("Canal {n}", "Kanal {n}"),
    (
        "classe {uid} hors des classes de courbes : lue pour sa séquence de courbes",
        "Klasse {uid} ist keine Kurvenklasse: wegen ihrer Kurvensequenz gelesen",
    ),
    (
        "courbe {g} : valeur de remplissage {v} ignorée (de vrais échantillons la prennent)",
        "Kurve {g}: Füllwert {v} ignoriert (echte Abtastwerte nehmen ihn an)",
    ),
    (
        "courbe {g} : valeur de remplissage illisible, ignorée",
        "Kurve {g}: unlesbarer Füllwert, ignoriert",
    ),
    (
        "courbe {g} : canaux sans définition (ni libellé ni unité)",
        "Kurve {g}: Kanäle ohne Definition (weder Bezeichnung noch Einheit)",
    ),
    (
        "courbe {g} : {d} définitions pour {c} canaux",
        "Kurve {g}: {d} Definitionen für {c} Kanäle",
    ),
    (
        "courbe {g}, canal {c} : sans sensibilité, valeurs brutes",
        "Kurve {g}, Kanal {c}: ohne Empfindlichkeit, Rohwerte",
    ),
    (
        "courbe {g}, canal {c} : unité hors UCUM",
        "Kurve {g}, Kanal {c}: Einheit außerhalb von UCUM",
    ),
    (
        "courbe {g}, canal {c} : unité qui n'est pas une tension, tracée sans échelle en mV",
        "Kurve {g}, Kanal {c}: Einheit ist keine Spannung, ohne mV-Skala gezeichnet",
    ),
    (
        "courbe {g} : {b} octets de données en trop, ignorés",
        "Kurve {g}: {b} überzählige Datenbytes ignoriert",
    ),
    (
        "{n} annotations vides ignorées",
        "{n} leere Annotationen ignoriert",
    ),
    ("Remarques de lecture ({n})", "Lesehinweise ({n})"),
    ("ECG", "EKG"),
    ("Audio", "Audio"),
    ("Courbes", "Kurven"),
    ("Instance de la courbe", "Instanz der Kurve"),
    (
        "Enregistrer les échantillons de la courbe affichée (CSV)",
        "Abtastwerte der angezeigten Kurve speichern (CSV)",
    ),
    ("Courbe illisible : {e}", "Kurve unlesbar: {e}"),
    ("Chargement de la courbe…", "Kurve wird geladen…"),
    ("Gain du canal", "Kanalverstärkung"),
    ("{n} canal(aux)", "{n} Kanal/Kanäle"),
    (
        "Enregistrer le son affiché (WAV 16 bits)",
        "Angezeigten Ton speichern (16-Bit-WAV)",
    ),
    (
        "Lecture impossible : fréquence d'échantillonnage de {hz} Hz, hors des 3 000 à 768 000 Hz que le navigateur lit",
        "Wiedergabe unmöglich: Abtastrate von {hz} Hz, außerhalb der 3.000 bis 768.000 Hz, die der Browser abspielt",
    ),
    (
        "Lecture impossible : aucun échantillon",
        "Wiedergabe unmöglich: keine Abtastwerte",
    ),
    (
        "Lecture impossible : {n} canaux, plus que les 32 que le navigateur est sûr de lire",
        "Wiedergabe unmöglich: {n} Kanäle, mehr als die 32, die der Browser sicher abspielt",
    ),
    (
        "A-law G.711 lu selon PS3.3 C.10.9.1.5, sans inversion des bits pairs",
        "G.711-A-Law gemäß PS3.3 C.10.9.1.5 gelesen, ohne Inversion der geraden Bits",
    ),
    (
        "La norme DICOM stocke l'A-law sans l'inversion des bits pairs de la transmission téléphonique ; un appareil qui écrirait l'octet de la ligne téléphonique sonnerait brouillé, et aucun fichier réel ne permet de le vérifier",
        "DICOM speichert A-Law ohne die Inversion der geraden Bits der Telefonübertragung; ein Gerät, das das Byte der Telefonleitung schriebe, klänge verzerrt, und keine echte Datei erlaubt es zu prüfen",
    ),
    (
        "μ-law G.711 lu selon PS3.3 C.10.9.1.5",
        "G.711-μ-Law gemäß PS3.3 C.10.9.1.5 gelesen",
    ),
    (
        "Le μ-law n'a pas d'inversion alternée des bits : le code DICOM est celui du tableau 2 de G.711",
        "μ-Law hat keine alternierende Bitinversion: der DICOM-Code ist der aus Tabelle 2 von G.711",
    ),
    (
        "Le navigateur n'a pas pu lire le son : {e}",
        "Der Browser konnte den Ton nicht abspielen: {e}",
    ),
    ("Pause (Espace)", "Pause (Leertaste)"),
    ("Lecture (Espace)", "Wiedergabe (Leertaste)"),
    ("Pause", "Pause"),
    ("Lecture", "Wiedergabe"),
    ("Volume sonore", "Lautstärke"),
    (
        "Cliquer pour se placer ; Espace : lecture ou pause ; ← / → : 1 s, Maj : 5 s",
        "Klicken zum Springen; Leertaste: Wiedergabe oder Pause; ← / →: 1 s, Umschalt: 5 s",
    ),
    (
        "Compas : glisser sur un canal mesure le temps et l'amplitude",
        "Messzirkel: auf einem Kanal ziehen misst Zeit und Amplitude",
    ),
    ("Compas", "Messzirkel"),
    ("Effacer les compas", "Messzirkel löschen"),
    ("Supprimer le compas", "Messzirkel entfernen"),
    ("Battement médian", "Medianschlag"),
    ("Rythme", "Rhythmus"),
    ("passe-haut {f} Hz", "Hochpass {f} Hz"),
    ("passe-bas {f} Hz", "Tiefpass {f} Hz"),
    ("coupe-bande {f} Hz", "Kerbfilter {f} Hz"),
    ("filtres : ", "Filter: "),
    ("Disposition des dérivations", "Ableitungsanordnung"),
    (
        "Dérivation de la bande de rythme",
        "Ableitung des Rhythmusstreifens",
    ),
    ("Vitesse du papier", "Papiergeschwindigkeit"),
    ("Gain", "Verstärkung"),
    (
        "Le millimètre affiché est nominal (96 pixels CSS par pouce) multiplié par le zoom : la taille réelle de l'écran n'est pas connue",
        "Der angezeigte Millimeter ist nominell (96 CSS-Pixel pro Zoll) mal Zoom: die wirkliche Bildschirmgröße ist nicht bekannt",
    ),
    ("Ajuster", "Anpassen"),
    (
        "Millimètre nominal (100 %)",
        "Nomineller Millimeter (100 %)",
    ),
    (
        "Compas : glisser sur un tracé mesure l'intervalle, la fréquence et l'amplitude",
        "Messzirkel: auf einer Ableitung ziehen misst Intervall, Frequenz und Amplitude",
    ),
    (
        "Les douze dérivations standard ne sont pas toutes là : un canal par rangée",
        "Nicht alle zwölf Standardableitungen sind vorhanden: ein Kanal pro Zeile",
    ),
    ("Mesures de l'appareil", "Messwerte des Geräts"),
    (
        "Texte de l'appareil, non validé",
        "Text des Geräts, nicht validiert",
    ),
    ("tous les canaux", "alle Kanäle"),
    ("Repères de l'appareil", "Markierungen des Geräts"),
    (
        "Le tracé est celui du fichier : la visionneuse ne le filtre pas",
        "Die Kurve ist die der Datei: der Viewer filtert sie nicht",
    ),
    (
        "les courbes se décodent dans un worker, indisponible ici",
        "Kurven werden in einem Worker dekodiert, hier nicht verfügbar",
    ),
    (
        "le module des courbes et vidéos ne se charge pas",
        "das Modul für Kurven und Videos lädt nicht",
    ),
    ("courbe indisponible", "Kurve nicht verfügbar"),
    ("Chargement de la vidéo…", "Video wird geladen…"),
    (
        "le décodage de la courbe s'est interrompu (mémoire insuffisante ?)",
        "die Dekodierung der Kurve wurde abgebrochen (zu wenig Speicher?)",
    ),
    // Video (BF-13)
    (
        "MPR indisponible pour une vidéo.",
        "MPR für ein Video nicht verfügbar.",
    ),
    (
        "Lire la vidéo de cette série, mise à part de ses images",
        "Das Video dieser Serie abspielen, getrennt von ihren Bildern",
    ),
    ("Vidéo", "Video"),
    ("vidéo", "Video"),
    ("1 vidéo à part", "1 Video getrennt"),
    (
        "Une vidéo est mise à part : la pile ne montre que les images fixes de la série",
        "Ein Video ist getrennt: der Stapel zeigt nur die Standbilder der Serie",
    ),
    ("VIDÉO", "VIDEO"),
    ("{n} vidéos à part", "{n} Videos getrennt"),
    (
        "{n} vidéos sont mises à part : la pile ne montre que les images fixes de la série",
        "{n} Videos sind getrennt: der Stapel zeigt nur die Standbilder der Serie",
    ),
    (
        "Image clé indisponible sur une vidéo.",
        "Kein Schlüsselbild in einem Video.",
    ),
    (
        "Cadence inconnue : 25 images par seconde supposées",
        "Unbekannte Bildrate: 25 Bilder pro Sekunde angenommen",
    ),
    (
        "Vidéo stéréo : vue de base seule",
        "Stereovideo: nur die Basisansicht",
    ),
    (
        "Vidéo 3D empaquetée : affichée telle que décodée",
        "Gepacktes 3D-Video: wie dekodiert angezeigt",
    ),
    ("Position dans la vidéo", "Position im Video"),
    (
        "Vitesse de lecture ([ et ])",
        "Wiedergabegeschwindigkeit ([ und ])",
    ),
    ("Lecture en boucle", "Endlosschleife"),
    ("Instance de la vidéo", "Videoinstanz"),
    (
        "Enregistrer la vidéo sur cet ordinateur",
        "Das Video auf diesem Computer speichern",
    ),
    ("Chargement de la série…", "Serie wird geladen…"),
    (
        "La vidéo peut être téléchargée et lue par un autre logiciel.",
        "Das Video kann heruntergeladen und mit einem anderen Programm abgespielt werden.",
    ),
    (
        "{n} piste(s) non vidéo non lue(s)",
        "{n} Nicht-Video-Spur(en) nicht gelesen",
    ),
    (
        "Son non lu : {n} piste(s) audio ignorée(s)",
        "Ton nicht wiedergegeben: {n} Audiospur(en) ignoriert",
    ),
    (
        "Son non lu : {a} piste(s) audio et {n} autre(s) ignorée(s)",
        "Ton nicht wiedergegeben: {a} Audiospur(en) und {n} weitere ignoriert",
    ),
    (
        "Le fichier annonce {declared} images, le flux en a {indexed} : le flux fait foi",
        "Die Datei gibt {declared} Bilder an, der Datenstrom hat {indexed}: der Datenstrom gilt",
    ),
    (
        "Flux tronqué : {n} images complètes",
        "Abgeschnittener Datenstrom: {n} vollständige Bilder",
    ),
    (
        "La syntaxe de transfert annonce {syntax}, le flux est en {stream}",
        "Die Transfersyntax gibt {syntax} an, der Datenstrom ist {stream}",
    ),
    (
        "{n} image(s) avant la première image clé ignorée(s)",
        "{n} Bild(er) vor dem ersten Schlüsselbild ignoriert",
    ),
    (
        "{n} image(s) sans horodatage : ordre du flux",
        "{n} Bild(er) ohne Zeitstempel: Reihenfolge des Datenstroms",
    ),
    ("Image {i} / {n}", "Bild {i} / {n}"),
    ("Vidéo {n}", "Video {n}"),
    (
        "Téléchargement de la vidéo : {n} / {total} Mo",
        "Video wird heruntergeladen: {n} / {total} MB",
    ),
    (
        "Téléchargement de la vidéo : {n} Mo",
        "Video wird heruntergeladen: {n} MB",
    ),
    (
        "Erreur du décodeur vidéo : {e}",
        "Fehler des Videodecoders: {e}",
    ),
    ("Vidéo illisible : {e}", "Unlesbares Video: {e}"),
    (
        "Ce navigateur n'a pas WebCodecs : la vidéo ne peut pas être lue ici",
        "Dieser Browser hat kein WebCodecs: das Video kann hier nicht abgespielt werden",
    ),
    (
        "Ce navigateur ne décode pas la vidéo {codec} ({string})",
        "Dieser Browser dekodiert kein {codec}-Video ({string})",
    ),
    ("Vidéo introuvable : {e}", "Video nicht gefunden: {e}"),
    ("Première image (Origine)", "Erstes Bild (Pos1)"),
    ("Image précédente (←)", "Vorheriges Bild (←)"),
    ("Image suivante (→)", "Nächstes Bild (→)"),
    ("Dernière image (Fin)", "Letztes Bild (Ende)"),
    ("Ajuster (R)", "Einpassen (R)"),
    ("image illisible", "unlesbares Bild"),
    (
        "le décodage MPEG-2 s'est arrêté (flux corrompu ou mémoire insuffisante) ; image {n} gardée",
        "die MPEG-2-Dekodierung wurde beendet (beschädigter Datenstrom oder zu wenig Speicher); Bild {n} beibehalten",
    ),
    (
        "{n} tranche(s) corrompue(s) masquée(s) en noir",
        "{n} beschädigte(r) Slice(s) schwarz verdeckt",
    ),
    (
        "Vidéo MPEG-2 non lue : {e}",
        "MPEG-2-Video nicht abgespielt: {e}",
    ),
    // Exports and drafts per study (BF-06)
    ("courant", "aktuell"),
    ("antérieur du {date}", "Voruntersuchung vom {date}"),
    ("autre examen du {date}", "andere Untersuchung vom {date}"),
    ("autre examen", "andere Untersuchung"),
    ("{study} ({detail})", "{study} ({detail})"),
    ("{study} : {e}", "{study}: {e}"),
    ("Échec pour {failed}", "Fehlgeschlagen für {failed}"),
    (
        "Enregistré : {ok}. Échec pour {failed}",
        "Gespeichert: {ok}. Fehlgeschlagen für {failed}",
    ),
    (
        "{n} couche(s), {m} mesure(s)",
        "{n} Ebene(n), {m} Messung(en)",
    ),
    (
        "{n} couche(s), {m} mesure(s), {k} image(s) clé(s)",
        "{n} Ebene(n), {m} Messung(en), {k} Schlüsselbild(er)",
    ),
    ("{study} : {counts}", "{study}: {counts}"),
    (
        "Brouillons du {date} à {heure} : {list}",
        "Entwürfe vom {date} um {heure}: {list}",
    ),
    (
        "hors des examens ouverts",
        "außerhalb der geöffneten Untersuchungen",
    ),
    (
        "Hors des examens ouverts",
        "Außerhalb der geöffneten Untersuchungen",
    ),
    ("{n} mesure(s)", "{n} Messung(en)"),
    (
        "{n} rapports enregistrés : {list}{note}.",
        "{n} Berichte gespeichert: {list}{note}.",
    ),
    (
        "{n} image(s) clé(s), {d} document(s)",
        "{n} Schlüsselbild(er), {d} Dokument(e)",
    ),
    (
        "Images clés enregistrées dans {n} examens : {list}{note}.",
        "Schlüsselbilder in {n} Untersuchungen gespeichert: {list}{note}.",
    ),
    ("examen", "Untersuchung"),
    // Several studies of the address (BF-06 task 5)
    ("Courant", "Aktuell"),
    ("Antérieur · {date}", "Voruntersuchung · {date}"),
    ("Autre examen · {date}", "Andere Untersuchung · {date}"),
    ("Autre examen", "Andere Untersuchung"),
    ("du {date}", "vom {date}"),
    ("sans identifiant", "ohne ID"),
    (
        "Au plus {max} examens s'ouvrent ensemble : {n} examen(s) de l'adresse ignoré(s).",
        "Höchstens {max} Untersuchungen werden zusammen geöffnet: {n} Untersuchung(en) der Adresse ignoriert.",
    ),
    (
        "Examen introuvable : {uid}.",
        "Untersuchung nicht gefunden: {uid}.",
    ),
    (
        "Examen indisponible : {uid} ({e}).",
        "Untersuchung nicht verfügbar: {uid} ({e}).",
    ),
    (
        "Examen {study} non ouvert : il est d'un autre patient, {other}, que l'examen courant, {current}.",
        "Untersuchung {study} nicht geöffnet: Sie gehört zu einem anderen Patienten, {other}, als die aktuelle Untersuchung, {current}.",
    ),
    (
        "Examen {study} fermé : ses images sont d'un autre patient, {other}, que l'examen courant, {current}. Ce qui y avait été dessiné est abandonné, ni enregistré ni gardé en brouillon.",
        "Untersuchung {study} geschlossen: Ihre Bilder gehören zu einem anderen Patienten, {other}, als die aktuelle Untersuchung, {current}. Was darauf gezeichnet wurde, wird verworfen, weder gespeichert noch als Entwurf behalten.",
    ),
    (
        "Examen {study} non ouvert : sans identifiant patient ({other} ; examen courant : {current}), il ne peut être comparé.",
        "Untersuchung {study} nicht geöffnet: Ohne Patienten-ID ({other}; aktuelle Untersuchung: {current}) ist kein Vergleich möglich.",
    ),
    (
        "Examen {study} non ouvert : l'identité du patient n'a pas pu être vérifiée sur ses images ({other} ; examen courant : {current}).",
        "Untersuchung {study} nicht geöffnet: Die Identität des Patienten konnte an ihren Bildern nicht geprüft werden ({other}; aktuelle Untersuchung: {current}).",
    ),
    (
        "Même identifiant patient, noms différents : {current} (examen courant) et {other} ({study}). Vérifiez qu'il s'agit du même patient.",
        "Gleiche Patienten-ID, verschiedene Namen: {current} (aktuelle Untersuchung) und {other} ({study}). Prüfen Sie, ob es derselbe Patient ist.",
    ),
    ("Masquer cet avis", "Hinweis ausblenden"),
    (
        "Déplier les séries de cet examen",
        "Serien dieser Untersuchung zeigen",
    ),
    (
        "Replier les séries de cet examen",
        "Serien dieser Untersuchung ausblenden",
    ),
    ("{n} série(s)", "{n} Serie(n)"),
    // The priors panel (BF-06 task 6)
    ("Examens antérieurs", "Voruntersuchungen"),
    ("Déplier les examens antérieurs", "Voruntersuchungen zeigen"),
    (
        "Replier les examens antérieurs",
        "Voruntersuchungen ausblenden",
    ),
    (
        "Patient sans identifiant : comparaison impossible",
        "Patient ohne ID: kein Vergleich möglich",
    ),
    ("Recherche impossible : {e}", "Suche fehlgeschlagen: {e}"),
    ("Aucun autre examen", "Keine andere Untersuchung"),
    (
        "Plus de {n} examens : seuls {n} sont listés.",
        "Mehr als {n} Untersuchungen: nur {n} sind aufgeführt.",
    ),
    ("Examen courant", "Aktuelle Untersuchung"),
    ("Sans date", "Ohne Datum"),
    ("Ouvrir à côté", "Daneben öffnen"),
    ("Ouverture…", "Wird geöffnet…"),
    (
        "Au plus {max} examens ouverts ensemble",
        "Höchstens {max} Untersuchungen zusammen geöffnet",
    ),
    ("examen courant absent", "keine aktuelle Untersuchung"),
    (
        "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Son brouillon reste dans ce navigateur, sans les zones.",
        "Segmentierungen, Messungen, Schlüsselbilder oder Zonen der Untersuchung {study} sind nicht im PACS gespeichert: Trotzdem schließen? Ihr Entwurf bleibt in diesem Browser, ohne die Zonen.",
    ),
    (
        "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Elles seront perdues.",
        "Segmentierungen, Messungen, Schlüsselbilder oder Zonen der Untersuchung {study} sind nicht im PACS gespeichert: Trotzdem schließen? Sie gehen verloren.",
    ),
    (
        "Des segmentations, mesures, images clés ou zones de l'examen {study} ne sont pas enregistrées sur le PACS : le fermer quand même ? Elles seront perdues ; son brouillon proposé, non repris, reste dans ce navigateur.",
        "Segmentierungen, Messungen, Schlüsselbilder oder Zonen der Untersuchung {study} sind nicht im PACS gespeichert: Trotzdem schließen? Sie gehen verloren; ihr angebotener, nicht fortgesetzter Entwurf bleibt in diesem Browser.",
    ),
    (
        "examen fermé dans la visionneuse : rien n'y est enregistré",
        "Untersuchung im Viewer geschlossen: nichts wird darin gespeichert",
    ),
    // Comparison and linked slices (BF-06 task 7)
    ("Lié · décalage {mm} mm", "Verknüpft · Versatz {mm} mm"),
    (
        "Repères différents : utilisez « Synchroniser ici »",
        "Unterschiedliche Bezugssysteme: „Hier synchronisieren“ verwenden",
    ),
    (
        "Aucune case visible d'un autre examen, parallèle et sans repère commun, à lier à la case active",
        "Keine sichtbare, parallele Zelle einer anderen Untersuchung ohne gemeinsames Bezugssystem, die mit der aktiven Zelle verknüpft werden kann",
    ),
    (
        "Ouvrez un examen antérieur pour comparer",
        "Öffnen Sie eine Voruntersuchung zum Vergleichen",
    ),
    (
        "Aucune série d'images dans la case active",
        "Keine Bildserie in der aktiven Zelle",
    ),
    (
        "Aucune série correspondante dans l'examen {study} : glissez-en une ici",
        "Keine passende Serie in der Untersuchung {study}: Ziehen Sie eine hierher",
    ),
    ("base : autre examen", "Basis: andere Untersuchung"),
    ("Comparer", "Vergleichen"),
    (
        "Côte à côte : la série active et la série correspondante d'un autre examen ouvert, coupes synchronisées",
        "Nebeneinander: die aktive Serie und die passende Serie einer anderen geöffneten Untersuchung, Schichten synchronisiert",
    ),
    ("Examen comparé", "Verglichene Untersuchung"),
    ("Synchroniser ici", "Hier synchronisieren"),
    (
        "Synchroniser ici, ou délier",
        "Hier synchronisieren oder lösen",
    ),
    (
        "Choisir l'onglet (molette : suivant, précédent)",
        "Registerkarte wählen (Mausrad: nächste, vorherige)",
    ),
    ("Délier", "Lösen"),
    (
        "Rompt les liens de la case active",
        "Löst die Verknüpfungen der aktiven Zelle",
    ),
    (
        "La case active n'est liée à aucune autre",
        "Die aktive Zelle ist mit keiner anderen verknüpft",
    ),
    ("valeur invalide", "ungültiger Wert"),
    ("modalité invalide", "ungültige Modalität"),
    ("modalité sans fenêtre", "Modalität ohne Fenster"),
    ("fenêtre invalide", "ungültiges Fenster"),
    ("outil inconnu", "unbekanntes Werkzeug"),
    (
        "outil non admis à l'ouverture",
        "Werkzeug beim Öffnen nicht zulässig",
    ),
    ("opacité hors de [0, 1]", "Deckkraft außerhalb von [0, 1]"),
    ("préréglage inconnu", "unbekannte Voreinstellung"),
    (
        "préréglage d'une autre modalité",
        "Voreinstellung einer anderen Modalität",
    ),
    ("action inconnue", "unbekannte Aktion"),
    ("plus de deux touches", "mehr als zwei Tasten"),
    ("touche invalide", "ungültige Taste"),
    ("touche réservée", "reservierte Taste"),
    ("touche déjà prise", "Taste bereits belegt"),
    (
        "Fichier trop gros pour des préférences.",
        "Datei zu groß für Einstellungen.",
    ),
    (
        "Ce n'est pas un fichier de préférences OxideViewer.",
        "Dies ist keine OxideViewer-Einstellungsdatei.",
    ),
    (
        "Préférences d'une version plus récente d'OxideViewer.",
        "Einstellungen einer neueren OxideViewer-Version.",
    ),
    ("Coupe suivante", "Nächste Schicht"),
    ("Coupe précédente", "Vorherige Schicht"),
    ("Réinitialiser", "Zurücksetzen"),
    (
        "Masquer ou montrer les superpositions",
        "Überlagerungen aus- oder einblenden",
    ),
    ("TEP seule ou fusionnée", "PET allein oder fusioniert"),
    (
        "Dose : lavis ou isodoses",
        "Dosis: Farbwäsche oder Isodosen",
    ),
    ("Tourner les plans MPR de −5°", "MPR-Ebenen um −5° drehen"),
    ("Tourner les plans MPR de +5°", "MPR-Ebenen um +5° drehen"),
    ("Supprimer la mesure choisie", "Ausgewählte Messung löschen"),
    ("Tourner vers la gauche", "Nach links drehen"),
    ("Tourner vers la droite", "Nach rechts drehen"),
    ("Tourner vers le haut", "Nach oben drehen"),
    ("Tourner vers le bas", "Nach unten drehen"),
    ("Fenêtrage", "Fensterung"),
    ("Espace", "Leertaste"),
    ("Suppr", "Entf"),
    ("Début", "Pos1"),
    ("Fin", "Ende"),
    ("Page préc.", "Bild ↑"),
    ("Page suiv.", "Bild ↓"),
    ("Inser", "Einfg"),
    ("Échap", "Esc"),
    ("Entrée", "Eingabe"),
    ("Maj", "Umschalt"),
    (
        "Échap ferme les dialogues et abandonne un tracé.",
        "Esc schließt Dialoge und verwirft eine laufende Zeichnung.",
    ),
    (
        "Entrée ferme un tracé et valide les dialogues.",
        "Eingabe schließt eine Zeichnung und bestätigt Dialoge.",
    ),
    (
        "Tab passe d'un contrôle à l'autre.",
        "Tab wechselt zwischen den Bedienelementen.",
    ),
    (
        "? ouvre la liste des raccourcis.",
        "? öffnet die Liste der Tastenkürzel.",
    ),
    (
        "Cette touche ne peut pas être lue : essayez-en une autre.",
        "Diese Taste kann nicht gelesen werden: Versuchen Sie eine andere.",
    ),
    ("{field} : {reason}", "{field}: {reason}"),
    (
        "Préférences du site ignorées : {why}",
        "Einstellungen der Website ignoriert: {why}",
    ),
    (
        "Préférences du site : 1 réglage ignoré ({list})",
        "Einstellungen der Website: 1 Einstellung ignoriert ({list})",
    ),
    (
        "Préférences du site : {n} réglages ignorés ({list})",
        "Einstellungen der Website: {n} Einstellungen ignoriert ({list})",
    ),
    (
        "Ne plus ouvrir les CT dans cette fenêtre",
        "CTs nicht mehr in diesem Fenster öffnen",
    ),
    (
        "Ouvrir les CT dans cette fenêtre",
        "CTs in diesem Fenster öffnen",
    ),
    (
        "Préréglage d'ouverture des CT",
        "Voreinstellung beim Öffnen von CTs",
    ),
    (
        "Ouvrir les CT avec ce préréglage",
        "CTs mit dieser Voreinstellung öffnen",
    ),
    (
        "Préréglage d'ouverture des IRM",
        "Voreinstellung beim Öffnen von MRTs",
    ),
    (
        "Ouvrir les IRM avec ce préréglage",
        "MRTs mit dieser Voreinstellung öffnen",
    ),
    ("Masquer les surfaces", "Oberflächen ausblenden"),
    ("Masquer la TEP", "PET ausblenden"),
    ("Afficher la TEP", "PET einblenden"),
    (
        "Fusionner sur la série anatomique",
        "Mit der anatomischen Serie fusionieren",
    ),
    ("Masquer la dose", "Dosis ausblenden"),
    ("Afficher la dose", "Dosis einblenden"),
    ("TEP masquée", "PET ausgeblendet"),
    ("Dose masquée", "Dosis ausgeblendet"),
    (
        "Image clé : marquer ou démarquer l'image affichée",
        "Schlüsselbild: angezeigtes Bild markieren oder Markierung aufheben",
    ),
    ("Ciné en sens inverse", "Cine rückwärts"),
    ("Rendu volumique 3D", "3D-Volumendarstellung"),
    (
        "Lie les coupes affichées de la case active et des cases d'un autre examen sans repère commun : elles se suivent ensuite avec ce décalage",
        "Verknüpft die angezeigten Schichten der aktiven Zelle und der Zellen einer anderen Untersuchung ohne gemeinsames Bezugssystem: Sie folgen einander dann mit diesem Versatz",
    ),
    (
        "La case active montre le rendu 3D de sa série",
        "Die aktive Zelle zeigt die 3D-Darstellung ihrer Serie",
    ),
    ("Images 2D", "2D-Bilder"),
    ("Vidéo, ECG et audio", "Video, EKG und Audio"),
    ("Souris et tactile", "Maus und Touch"),
    ("Afficher les raccourcis", "Tastenkürzel anzeigen"),
    ("Fermer un dialogue, annuler", "Dialog schließen, abbrechen"),
    (
        "segmentation, zones d'une lame",
        "Segmentierung, Zonen eines Objektträgers",
    ),
    ("Refaire", "Wiederholen"),
    ("Annuler la rotation en cours", "Laufende Drehung abbrechen"),
    ("Fermer le tracé", "Zeichnung schließen"),
    ("Retirer le dernier sommet", "Letzten Eckpunkt entfernen"),
    ("Abandonner le tracé", "Zeichnung verwerfen"),
    (
        "Point de contrôle précédent ou suivant",
        "Vorheriger oder nächster Kontrollpunkt",
    ),
    (
        "couche d'énergie d'un faisceau d'ions",
        "Energieschicht eines Ionenstrahls",
    ),
    (
        "Faisceau précédent ou suivant",
        "Vorheriger oder nächster Strahl",
    ),
    ("Lecture ou pause", "Wiedergabe oder Pause"),
    ("Image précédente", "Vorheriges Bild"),
    ("Image suivante", "Nächstes Bild"),
    ("Première ou dernière image", "Erstes oder letztes Bild"),
    ("Plus lent ou plus rapide", "Langsamer oder schneller"),
    ("Ajuster à la case", "An die Zelle anpassen"),
    ("Défiler d'une seconde", "Um eine Sekunde blättern"),
    ("Défiler d'une page", "Um eine Seite blättern"),
    (
        "Supprimer le compas choisi",
        "Ausgewählten Messzirkel löschen",
    ),
    ("Désélectionner", "Auswahl aufheben"),
    ("audio", "Audio"),
    ("Changer de coupe", "Schicht wechseln"),
    (
        "au doigt : deux doigts glissés verticalement",
        "per Touch: zwei Finger vertikal ziehen",
    ),
    (
        "Faire défiler un seul côté d'un lien",
        "Nur eine Seite einer Verknüpfung blättern",
    ),
    ("examens comparés", "verglichene Untersuchungen"),
    ("Fenêtre de la TEP", "PET-Fenster"),
    ("outil Fenêtrage", "Werkzeug Fensterung"),
    (
        "Épaisseur sur les trois plans",
        "Schichtdicke auf allen drei Ebenen",
    ),
    ("menu « Épaisseur »", "Menü „Schichtdicke“"),
    (
        "Fermer un polygone ou une polyligne",
        "Polygon oder Polylinie schließen",
    ),
    (
        "Placer la croix sur le point visé",
        "Fadenkreuz auf den anvisierten Punkt setzen",
    ),
    ("Zoomer et déplacer", "Zoomen und verschieben"),
    ("pincer", "zusammenziehen"),
    ("Zoomer un PDF", "PDF zoomen"),
    ("Partout", "Überall"),
    ("Navigation", "Navigation"),
    ("Superpositions", "Überlagerungen"),
    ("outil Croix", "Werkzeug Fadenkreuz"),
    ("Mesures et images clés", "Messungen und Schlüsselbilder"),
    ("Tracé en cours", "Laufende Zeichnung"),
    ("polygone, polyligne", "Polygon, Polylinie"),
    ("ECG et audio", "EKG und Audio"),
    ("Maj : 1°", "Umschalt: 1°"),
    ("TEP, dose et surfaces", "PET, Dosis und Oberflächen"),
    ("isosurfaces ou MIP", "Isoflächen oder MIP"),
    ("TEP et dose", "PET und Dosis"),
    (
        "Quitter vers une vue standard",
        "Zu einer Standardansicht wechseln",
    ),
    ("Molette", "Mausrad"),
    ("Glisser", "Ziehen"),
    ("Clic", "Klick"),
    ("Double-clic", "Doppelklick"),
    ("Deux doigts", "Zwei Finger"),
    ("Double tape", "Doppeltippen"),
    ("Général", "Allgemein"),
    ("Affichage", "Anzeige"),
    ("Raccourcis", "Tastenkürzel"),
    ("Images", "Bilder"),
    (
        "Préférences rendues aux valeurs par défaut.",
        "Einstellungen auf die Standardwerte zurückgesetzt.",
    ),
    (
        "Connectez-vous pour régler vos préférences.",
        "Melden Sie sich an, um Ihre Einstellungen festzulegen.",
    ),
    (
        "Ce navigateur n'a pas pu enregistrer vos préférences : elles valent pour cette page seulement.",
        "Dieser Browser konnte Ihre Einstellungen nicht speichern: Sie gelten nur für diese Seite.",
    ),
    ("Exporter", "Exportieren"),
    ("Importer", "Importieren"),
    (
        "Réinitialiser les préférences",
        "Einstellungen zurücksetzen",
    ),
    (
        "Rendre toutes vos préférences aux valeurs par défaut ? La langue ne change pas.",
        "Alle Einstellungen auf die Standardwerte zurücksetzen? Die Sprache bleibt.",
    ),
    (
        "{n} réglage(s) importé(s).",
        "{n} Einstellung(en) importiert.",
    ),
    (
        "{n} réglage(s) importé(s) ; écartés : {list}.",
        "{n} Einstellung(en) importiert; ausgelassen: {list}.",
    ),
    ("Import refusé : {why}", "Import abgelehnt: {why}"),
    ("Valeur par défaut du site", "Standardwert der Website"),
    ("(site)", "(Website)"),
    ("Celle du fichier", "Die der Datei"),
    ("Personnalisée", "Benutzerdefiniert"),
    ("Fenêtres d'ouverture", "Fenster beim Öffnen"),
    (
        "La fenêtre où s'ouvrent les images en niveaux de gris de chaque modalité. Un état de présentation et votre propre fenêtrage l'emportent ; R y revient.",
        "Das Fenster, in dem Graustufenbilder jeder Modalität geöffnet werden. Ein Präsentationszustand und Ihre eigene Fensterung haben Vorrang; R kehrt dorthin zurück.",
    ),
    ("Ajouter une modalité…", "Modalität hinzufügen…"),
    ("Outil à l'ouverture", "Werkzeug beim Öffnen"),
    ("Synchronisations", "Synchronisierungen"),
    ("Nouvelles segmentations", "Neue Segmentierungen"),
    ("IRM", "MRT"),
    ("2D et 3D", "2D und 3D"),
    ("Appuyez sur une touche…", "Taste drücken…"),
    ("Modifier", "Ändern"),
    (
        "Ces raccourcis servent avec un clavier physique.",
        "Diese Tastenkürzel gelten mit einer physischen Tastatur.",
    ),
    (
        "Aucune touche par défaut : donnez-en une aux outils que vous prenez souvent.",
        "Standardmäßig keine Taste: Geben Sie den häufig genutzten Werkzeugen eine.",
    ),
    ("Touches fixes", "Feste Tasten"),
    (
        "Celles des dialogues, des tracés, de la vue du faisceau et des cases vidéo, ECG et audio ne se réassignent pas.",
        "Die Tasten der Dialoge, Zeichnungen, der Strahlansicht und der Video-, EKG- und Audiozellen lassen sich nicht neu belegen.",
    ),
    (
        "« {key} » reprise par « {action} »",
        "„{key}“ übernommen von „{action}“",
    ),
    ("Raccourcis clavier ({key})", "Tastenkürzel ({key})"),
    ("Raccourcis clavier", "Tastenkürzel"),
    ("Tout", "Alle"),
    ("case active", "aktive Zelle"),
    (
        "Aucun raccourci ne correspond à « {q} ».",
        "Kein Tastenkürzel passt zu „{q}“.",
    ),
    ("Chercher", "Suchen"),
    (
        "Chercher une action ou une touche",
        "Aktion oder Taste suchen",
    ),
    ("Contexte", "Kontext"),
    ("touche fixe", "feste Taste"),
    ("modifiée par vous", "von Ihnen geändert"),
    ("Modifier les raccourcis…", "Tastenkürzel ändern…"),
    (
        "le module des préférences ne se charge pas",
        "das Einstellungsmodul lädt nicht",
    ),
    // Refining a segmentation (BF-30)
    ("{name} (affinée)", "{name} (verfeinert)"),
    ("{name} (affinée {n})", "{name} (verfeinert {n})"),
    (
        "{n} segment(s) copié(s) dans « {name} ».",
        "{n} Segment(e) nach „{name}“ kopiert.",
    ),
    (
        "{n} segment(s) copié(s) dans {k} couches : {names}.",
        "{n} Segment(e) in {k} Ebenen kopiert: {names}.",
    ),
    (
        "Seuil {p} % : copie binaire.",
        "Schwelle {p} %: binäre Kopie.",
    ),
    (
        "La source reste affichée en contour pour comparer.",
        "Die Quelle bleibt als Kontur zum Vergleich sichtbar.",
    ),
    (
        "La copie est sur la série « {s} » : affichée dans la case pour la modifier.",
        "Die Kopie liegt auf der Serie „{s}“: zum Bearbeiten im Feld angezeigt.",
    ),
    (
        "Workflow suivi sur la copie : ses outils s'ouvrent une fois la copie faite",
        "Auf der Kopie verfolgter Workflow: seine Werkzeuge öffnen sich, sobald die Kopie erstellt ist",
    ),
    (
        "{n} segment(s) modifié(s) sur {total}",
        "{n} von {total} Segment(en) geändert",
    ),
    (
        "la source a été retirée : rien n'a été créé",
        "die Quelle wurde entfernt: nichts wurde erstellt",
    ),
    (
        "la série ne prend pas de nouvelle segmentation : rien n'a été créé",
        "die Serie nimmt keine neue Segmentierung an: nichts wurde erstellt",
    ),
    (
        "Annulé : rien n'a été créé.",
        "Abgebrochen: nichts wurde erstellt.",
    ),
    ("Affinage impossible : {e}", "Verfeinern nicht möglich: {e}"),
    (
        "{n} segment(s) coché(s) sur {total}",
        "{n} von {total} Segment(en) ausgewählt",
    ),
    ("Affiner une segmentation", "Segmentierung verfeinern"),
    (
        "Copie éditable sur la série « {s} » ; la source reste inchangée.",
        "Bearbeitbare Kopie auf der Serie „{s}“; die Quelle bleibt unverändert.",
    ),
    ("Filtrer par nom ou type", "Nach Name oder Typ filtern"),
    ("Tout cocher", "Alle auswählen"),
    ("Tout décocher", "Keine auswählen"),
    ("Cocher les visibles", "Sichtbare auswählen"),
    ("Seuil (%)", "Schwelle (%)"),
    (
        "Source fractionnaire : un voxel est copié si sa fraction atteint le seuil ; la copie est binaire.",
        "Fraktionale Quelle: Ein Voxel wird kopiert, wenn sein Anteil die Schwelle erreicht; die Kopie ist binär.",
    ),
    ("Affiner", "Verfeinern"),
    (
        "Par rapport à la source : volume ajouté, volume retiré, Dice",
        "Gegenüber der Quelle: hinzugefügtes Volumen, entferntes Volumen, Dice",
    ),
    ("modifié", "geändert"),
    ("Comparaison en cours…", "Vergleich läuft…"),
    (
        "Comparaison indisponible : la source n'est plus affichée (un double-clic sur sa carte la recharge).",
        "Vergleich nicht verfügbar: Die Quelle wird nicht mehr angezeigt (ein Doppelklick auf ihre Karte lädt sie erneut).",
    ),
    (
        "Comparaison indisponible : source introuvable dans l'étude.",
        "Vergleich nicht verfügbar: Quelle in der Studie nicht gefunden.",
    ),
    (
        "Créer une copie éditable de segments de cette segmentation, pour les corriger",
        "Eine bearbeitbare Kopie von Segmenten dieser Segmentierung erstellen, um sie zu korrigieren",
    ),
    ("Affiner…", "Verfeinern…"),
    ("Filtrer les segments", "Segmente filtern"),
    (
        "Une segmentation se charge : attendre la fin du chargement.",
        "Eine Segmentierung wird geladen: bitte warten, bis sie geladen ist.",
    ),
    (
        "Source introuvable dans l'étude pour {n} segmentation(s) affinée(s) : comparaison indisponible.",
        "Quelle in der Studie für {n} verfeinerte Segmentierung(en) nicht gefunden: Vergleich nicht verfügbar.",
    ),
    // Refinement tools (BF-30, EF-30.5)
    (
        "la couche est en lecture seule",
        "die Ebene ist schreibgeschützt",
    ),
    ("la couche est masquée", "die Ebene ist ausgeblendet"),
    ("aucun segment actif", "kein aktives Segment"),
    (
        "le segment actif est verrouillé",
        "das aktive Segment ist gesperrt",
    ),
    (
        "le segment actif est masqué",
        "das aktive Segment ist ausgeblendet",
    ),
    ("le segment actif est vide", "das aktive Segment ist leer"),
    (
        "le segment actif est verrouillé ou masqué",
        "das aktive Segment ist gesperrt oder ausgeblendet",
    ),
    (
        "volume négatif ou invalide",
        "negatives oder ungültiges Volumen",
    ),
    (
        "rayon hors de 0,1 à 50 mm",
        "Radius außerhalb von 0,1 bis 50 mm",
    ),
    (
        "la géométrie de la série ne s'y prête pas",
        "die Geometrie der Serie lässt es nicht zu",
    ),
    ("zone de calcul invalide", "ungültiger Rechenbereich"),
    (
        "la zone de calcul est trop grande ({n} Mi voxels ; {max} Mi au plus)",
        "der Rechenbereich ist zu groß ({n} Mi Voxel; höchstens {max} Mi)",
    ),
    (
        "les outils d'affinage s'exécutent dans un worker, indisponible ici",
        "die Verfeinerungswerkzeuge laufen in einem Worker, der hier nicht verfügbar ist",
    ),
    (
        "le calcul s'est interrompu (mémoire insuffisante ?)",
        "die Berechnung wurde abgebrochen (Speicher nicht ausreichend?)",
    ),
    ("résultat du calcul illisible", "unlesbares Rechenergebnis"),
    (
        "Résultat abandonné : le segment a changé pendant le calcul.",
        "Ergebnis verworfen: Das Segment hat sich während der Berechnung geändert.",
    ),
    (
        "Rien n'a été changé : le résultat viderait le segment.",
        "Nichts wurde geändert: Das Ergebnis würde das Segment leeren.",
    ),
    (
        "Résultat abandonné : la couche a été retirée.",
        "Ergebnis verworfen: Die Ebene wurde entfernt.",
    ),
    ("Aucun îlot à retirer.", "Keine Insel zu entfernen."),
    ("1 îlot retiré ({v} mm³)", "1 Insel entfernt ({v} mm³)"),
    (
        "{n} îlots retirés ({v} mm³)",
        "{n} Inseln entfernt ({v} mm³)",
    ),
    ("Aucun trou à remplir.", "Kein Loch zu füllen."),
    ("1 trou rempli ({v} mm³)", "1 Loch gefüllt ({v} mm³)"),
    (
        "{n} trous remplis ({v} mm³)",
        "{n} Löcher gefüllt ({v} mm³)",
    ),
    ("Aucun changement.", "Keine Änderung."),
    (
        "Marge +{r} mm : {v} mm³ ajoutés",
        "Rand +{r} mm: {v} mm³ hinzugefügt",
    ),
    (
        "Marge −{r} mm : {v} mm³ retirés",
        "Rand −{r} mm: {v} mm³ entfernt",
    ),
    (
        "Lissage {r} mm : +{a} mm³, −{b} mm³",
        "Glättung {r} mm: +{a} mm³, −{b} mm³",
    ),
    ("Calcul…", "Berechnung…"),
    ("Affiner le segment actif", "Aktives Segment verfeinern"),
    ("Îlots à retirer", "Zu entfernende Inseln"),
    ("Garder le plus grand", "Größte behalten"),
    ("Retirer ceux de moins de…", "Kleinere entfernen als…"),
    ("Volume (mm³)", "Volumen (mm³)"),
    ("Îlots", "Inseln"),
    (
        "Garde la plus grande composante du segment actif, ou retire celles de moins du volume donné",
        "Behält die größte Komponente des aktiven Segments oder entfernt die unter dem angegebenen Volumen",
    ),
    ("Trous à remplir", "Zu füllende Löcher"),
    ("par coupe", "pro Schicht"),
    ("en 3D", "in 3D"),
    ("Remplir les trous", "Löcher füllen"),
    (
        "Remplit les régions que le segment actif entoure, dans chaque coupe ou en 3D",
        "Füllt die vom aktiven Segment umschlossenen Bereiche, in jeder Schicht oder in 3D",
    ),
    ("Marge (mm)", "Rand (mm)"),
    (
        "Agrandit (+) ou réduit (−) le segment actif de la distance donnée",
        "Vergrößert (+) oder verkleinert (−) das aktive Segment um den angegebenen Abstand",
    ),
    ("Rayon de lissage (mm)", "Glättungsradius (mm)"),
    ("Lisser", "Glätten"),
    (
        "Fermeture puis ouverture de ce rayon : comble les creux, retire les fuites plus étroites que deux rayons",
        "Schließen, dann Öffnen mit diesem Radius: füllt Einbuchtungen, entfernt Ausläufer schmaler als zwei Radien",
    ),
    (
        "Sans cette case, seul le fond est pris ; jamais un segment verrouillé ou masqué",
        "Ohne dieses Kästchen wird nur der Hintergrund genommen; nie ein gesperrtes oder ausgeblendetes Segment",
    ),
    (
        "Écraser les autres segments",
        "Andere Segmente überschreiben",
    ),
    (
        "Voisinage 6-connexe (par les faces) ; distances en mm.",
        "6er-Nachbarschaft (über Flächen); Abstände in mm.",
    ),
    ("Que font ces outils ?", "Was machen diese Werkzeuge?"),
    (
        "Ces outils corrigent la forme du segment actif, celui choisi dans la légende, et de lui seul : les retouches habituelles d'une segmentation automatique. Chaque opération s'annule en une seule étape.",
        "Diese Werkzeuge korrigieren die Form des aktiven Segments, des in der Legende gewählten, und nur dieses: die üblichen Nachbesserungen einer automatischen Segmentierung. Jeder Vorgang lässt sich in einem einzigen Schritt rückgängig machen.",
    ),
    (
        "Un îlot est un morceau du segment détaché du reste : des voxels qui ne le touchent par aucune face.",
        "Eine Insel ist ein vom Rest abgetrenntes Stück des Segments: Voxel, die ihn über keine Fläche berühren.",
    ),
    (
        "ne conserve que le plus gros morceau et retire tous les autres.",
        "behält nur das größte Stück und entfernt alle anderen.",
    ),
    (
        "retire seulement les morceaux plus petits que le volume donné, en mm³ (des taches parasites, par exemple), et garde les autres.",
        "entfernt nur die Stücke, die kleiner als das angegebene Volumen in mm³ sind (z. B. Störflecken), und behält die anderen.",
    ),
    (
        "dans chaque coupe, toute zone de fond que le segment entoure complètement, sans toucher le bord de l'image, est remplie : un anneau devient un disque, et un tube creux est rempli même s'il est ouvert à ses extrémités.",
        "in jeder Schicht wird jeder Hintergrundbereich gefüllt, den das Segment vollständig umschließt, ohne den Bildrand zu berühren: Ein Ring wird zur Scheibe, und ein hohles Rohr wird gefüllt, auch wenn es an seinen Enden offen ist.",
    ),
    (
        "seules les cavités fermées dans toutes les directions sont remplies : l'intérieur d'un tube ouvert à ses extrémités reste vide.",
        "nur in allen Richtungen geschlossene Hohlräume werden gefüllt: Das Innere eines an seinen Enden offenen Rohrs bleibt leer.",
    ),
    (
        "Agrandit le segment de la distance donnée en mm (valeur positive) ou le réduit (valeur négative), dans les trois directions.",
        "Vergrößert das Segment um den angegebenen Abstand in mm (positiver Wert) oder verkleinert es (negativer Wert), in allen drei Richtungen.",
    ),
    (
        "Ferme puis ouvre le segment avec une boule de ce rayon : comble les creux et les fentes étroites, puis retire les fuites et les excroissances plus étroites que deux rayons.",
        "Schließt und öffnet das Segment dann mit einer Kugel dieses Radius: füllt Dellen und schmale Spalten, entfernt dann Ausläufer und Auswüchse, die schmaler als zwei Radien sind.",
    ),
    (
        "Sans cette case, les outils ne prennent que du fond : un voxel d'un autre segment lui reste. Cochée, ils peuvent prendre les voxels des autres segments. Un segment verrouillé ou masqué n'est jamais modifié, et un résultat qui viderait le segment est abandonné.",
        "Ohne dieses Kästchen nehmen die Werkzeuge nur Hintergrund: Ein Voxel eines anderen Segments bleibt dessen. Angekreuzt dürfen sie die Voxel der anderen Segmente nehmen. Ein gesperrtes oder ausgeblendetes Segment wird nie verändert, und ein Ergebnis, das das Segment leeren würde, wird verworfen.",
    ),
    ("Voisinage et distances", "Nachbarschaft und Abstände"),
    (
        "Deux voxels se touchent quand ils partagent une face (6-connexité) : un voxel relié au reste seulement par une arête ou un coin forme un îlot à part. Distances et volumes tiennent compte de la taille réelle des voxels.",
        "Zwei Voxel berühren sich, wenn sie eine Fläche teilen (6er-Konnektivität): Ein nur über eine Kante oder Ecke mit dem Rest verbundenes Voxel bildet eine eigene Insel. Abstände und Volumen berücksichtigen die tatsächliche Größe der Voxel.",
    ),
    (
        "valeur manquante ou illisible",
        "fehlender oder unlesbarer Wert",
    ),
    (
        "Résultat abandonné : un segment a été verrouillé ou masqué pendant le calcul.",
        "Ergebnis verworfen: Ein Segment wurde während der Berechnung gesperrt oder ausgeblendet.",
    ),
    (
        "Résultat abandonné : un trait était en cours ; relancer l'outil.",
        "Ergebnis verworfen: Ein Strich war im Gange; Werkzeug erneut ausführen.",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_unique_non_empty_entries_with_the_same_placeholders() {
        let mut seen = std::collections::HashSet::new();
        let placeholders = |s: &str| {
            let mut names: Vec<String> = s
                .split('{')
                .skip(1)
                .filter_map(|p| p.split_once('}').map(|(n, _)| n.to_owned()))
                .collect();
            names.sort();
            names
        };
        for table in [EN, DE, IT] {
            seen.clear();
            for (fr, translated) in table {
                assert!(seen.insert(*fr), "duplicate entry {fr:?}");
                assert!(!translated.trim().is_empty(), "empty translation of {fr:?}");
                assert_eq!(
                    placeholders(fr),
                    placeholders(translated),
                    "placeholders of {fr:?}"
                );
                // Leading and trailing spaces glue texts together.
                assert_eq!(fr.starts_with(' '), translated.starts_with(' '), "{fr:?}");
                assert_eq!(fr.ends_with(' '), translated.ends_with(' '), "{fr:?}");
            }
        }
    }

    #[test]
    fn measure_words_follow_the_language() {
        use oxideviewer_core::annotation::MeasureWords;
        assert_eq!(measure_words_in(Lang::Fr), MeasureWords::FRENCH);
        let english = measure_words_in(Lang::En);
        assert_eq!((english.mean, english.segments), ("mean", "segments"));
        let german = measure_words_in(Lang::De);
        assert_eq!(
            (german.mean, german.segment, german.segments),
            ("Mittel", "Segment", "Segmente")
        );
        let italian = measure_words_in(Lang::It);
        assert_eq!(
            (italian.mean, italian.segment, italian.segments),
            ("media", "segmento", "segmenti")
        );
    }

    #[test]
    fn overlay_lines_of_slabs_and_oblique_planes() {
        let line = |lang, text| overlay_line_in(lang, text);
        assert_eq!(
            line(Lang::Fr, "Moy. 10 mm (6/11 coupes)"),
            "Moy. 10 mm (6/11 coupes)"
        );
        assert_eq!(
            line(Lang::En, "Moy. 10 mm (6/11 coupes)"),
            "Mean 10 mm (6/11 slices)"
        );
        assert_eq!(
            line(Lang::De, "MIP 20 mm (6/11 coupes)"),
            "MIP 20 mm (6/11 Schichten)"
        );
        assert_eq!(line(Lang::En, "MinIP 5 mm"), "MinIP 5 mm");
        assert_eq!(line(Lang::En, "Oblique 30°"), "Oblique 30°");
        assert_eq!(line(Lang::De, "Oblique 30°"), "Schräg 30°");
        assert_eq!(line(Lang::En, "Ép. 2 mm"), "Thk. 2 mm");
        assert_eq!(line(Lang::En, "Y: 3.0 mm"), "Y: 3.0 mm");
        assert_eq!(line(Lang::En, "Dose : plan central"), "Dose: central plane");
        assert_eq!(
            line(Lang::De, "Épaisseur en calcul"),
            "Schichtdicke wird berechnet"
        );
        assert_eq!(line(Lang::Fr, "Épaisseur en calcul"), "Épaisseur en calcul");
        assert_eq!(
            line(Lang::It, "Moy. 10 mm (6/11 coupes)"),
            "Med. 10 mm (6/11 strati)"
        );
        assert_eq!(line(Lang::It, "Coupe 3/64"), "Strato 3/64");
    }

    #[test]
    fn german_and_italian_tables_translate_every_english_entry() {
        let english: Vec<&str> = EN.iter().map(|(fr, _)| *fr).collect();
        for (name, table) in [("DE", DE), ("IT", IT)] {
            let texts: Vec<&str> = table.iter().map(|(fr, _)| *fr).collect();
            let missing: Vec<_> = english.iter().filter(|t| !texts.contains(t)).collect();
            let extra: Vec<_> = texts.iter().filter(|t| !english.contains(t)).collect();
            assert!(missing.is_empty(), "missing in {name}: {missing:#?}");
            assert!(extra.is_empty(), "{name}, not in EN: {extra:#?}");
        }
    }

    #[test]
    fn translation_falls_back_to_french() {
        assert_eq!(translate(Lang::En, "Mesures"), "Measurements");
        assert_eq!(translate(Lang::Fr, "Mesures"), "Mesures");
        assert_eq!(
            translate(Lang::En, "pas dans la table"),
            "pas dans la table"
        );
        assert_eq!(
            fill(
                "{n} mesure(s) chargée(s) ; {m} introuvable(s).",
                &[("n", "2".into()), ("m", "1".into())]
            ),
            "2 mesure(s) chargée(s) ; 1 introuvable(s)."
        );
        assert_eq!(Lang::parse("en-GB"), Some(Lang::En));
        // English unless the address or the browser's stored choice says otherwise.
        assert_eq!(Lang::default(), Lang::En);
        assert_eq!(Lang::parse("de-CH"), Some(Lang::De));
        assert_eq!(Lang::parse("it-CH"), Some(Lang::It));
        assert_eq!(Lang::parse("es"), None);
        assert_eq!(translate(Lang::It, "Mesures"), "Misure");
        assert_eq!(
            translate(Lang::It, "pas dans la table"),
            "pas dans la table"
        );
        assert_eq!(translate(Lang::De, "Mesures"), "Messungen");
        assert_eq!(
            translate(Lang::De, "pas dans la table"),
            "pas dans la table"
        );
        for l in Lang::ALL {
            assert_eq!(Lang::parse(l.code()), Some(l));
        }
    }

    #[test]
    fn every_translated_text_is_in_the_table() {
        let sources = [
            include_str!("app.rs"),
            include_str!("pages/study_list.rs"),
            include_str!("pages/viewer.rs"),
            include_str!("components/toolbar.rs"),
            include_str!("components/slab_menu.rs"),
            include_str!("components/window_preset_menu.rs"),
            include_str!("components/series_panel.rs"),
            include_str!("data.rs"),
            include_str!("transcoding.rs"),
            include_str!("components/segmentation_panel.rs"),
            include_str!("seg_derive.rs"),
            include_str!("components/seg_derive_dialog.rs"),
            include_str!("seg_refine.rs"),
            include_str!("components/seg_refine_tools.rs"),
            include_str!("segment_metrics.rs"),
            include_str!("lung_rads.rs"),
            include_str!("components/measurements_panel.rs"),
            include_str!("measure_values.rs"),
            include_str!("reports.rs"),
            include_str!("components/questionnaire_dialog.rs"),
            include_str!("components/viewport.rs"),
            include_str!("components/annotation_layer.rs"),
            include_str!("trace.rs"),
            include_str!("components/presentation_layer.rs"),
            include_str!("components/presentation_menu.rs"),
            include_str!("components/slide_viewport.rs"),
            include_str!("components/slide_overlay.rs"),
            include_str!("components/zone_panel.rs"),
            include_str!("components/tag_browser.rs"),
            include_str!("components/workflow_chooser.rs"),
            include_str!("components/sr_viewport.rs"),
            include_str!("sr_documents.rs"),
            include_str!("presentations.rs"),
            include_str!("sr_links.rs"),
            include_str!("fusion.rs"),
            include_str!("components/color_scale.rs"),
            include_str!("components/pet_menu.rs"),
            include_str!("components/rtstruct_panel.rs"),
            include_str!("components/rt_layer.rs"),
            include_str!("rtstruct.rs"),
            include_str!("dose.rs"),
            include_str!("overlay_volumes.rs"),
            include_str!("components/dose_menu.rs"),
            include_str!("components/isodose_layer.rs"),
            include_str!("components/isodose_legend.rs"),
            include_str!("components/copy_button.rs"),
            include_str!("components/status_message.rs"),
            include_str!("components/confirm_dialog.rs"),
            include_str!("components/disclaimer.rs"),
            include_str!("components/draft_banner.rs"),
            include_str!("components/study_notices.rs"),
            include_str!("studies.rs"),
            include_str!("study_exports.rs"),
            include_str!("drafts.rs"),
            include_str!("download.rs"),
            include_str!("components/settings_dialog.rs"),
            include_str!("components/about_dialog.rs"),
            include_str!("dvh.rs"),
            include_str!("components/dvh_dialog.rs"),
            include_str!("dvh_png.rs"),
            include_str!("dose_objectives.rs"),
            include_str!("plans.rs"),
            include_str!("components/plan_panel.rs"),
            include_str!("components/plan_layer.rs"),
            include_str!("vrt.rs"),
            include_str!("vrt_surfaces.rs"),
            include_str!("render/volume.rs"),
            include_str!("components/volume_viewport.rs"),
            include_str!("components/vrt_panel.rs"),
            include_str!("components/vrt_marks.rs"),
            include_str!("key_images.rs"),
            include_str!("components/key_images_section.rs"),
            include_str!("components/key_image_badge.rs"),
            include_str!("waveforms.rs"),
            include_str!("components/waveform_viewport.rs"),
            include_str!("components/ecg_view.rs"),
            include_str!("decode_worker.rs"),
            include_str!("components/video_viewport.rs"),
            include_str!("media_cell.rs"),
            include_str!("media_host.rs"),
            include_str!("video_codec.rs"),
            include_str!("video_load.rs"),
            include_str!("video.rs"),
            include_str!("sync_links.rs"),
            include_str!("config.rs"),
            include_str!("preferences.rs"),
            include_str!("keymap.rs"),
            include_str!("shortcuts.rs"),
            include_str!("components/display_preferences.rs"),
            include_str!("components/key_preferences.rs"),
            include_str!("components/shortcuts_dialog.rs"),
            include_str!("components/shortcuts_panel.rs"),
            include_str!("components/preferences_panel.rs"),
            include_str!("preferences_host.rs"),
        ];
        let table: std::collections::HashSet<&str> = EN.iter().map(|(fr, _)| *fr).collect();
        let mut missing = Vec::new();
        for source in sources {
            for call in ["tr(", "trf("] {
                for (at, _) in source.match_indices(call) {
                    // Not the end of another name (`attr(`, `str(`).
                    let before = source[..at].chars().next_back().unwrap_or(' ');
                    if before.is_alphanumeric() || before == '_' {
                        continue;
                    }
                    // A literal, on the same line or the next (rustfmt puts a
                    // long one there).
                    let Some(chunk) = source[at + call.len()..].trim_start().strip_prefix('"')
                    else {
                        continue;
                    };
                    let text = chunk.split('"').next().unwrap_or_default();
                    if !text.is_empty() && !table.contains(text.replace("\\n", "\n").as_str()) {
                        missing.push(text.to_owned());
                    }
                }
            }
        }
        assert!(missing.is_empty(), "untranslated: {missing:#?}");
    }
}
