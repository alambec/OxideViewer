//! Dose objectives of the DVH dialog: those `config.json` gives per
//! structure name (`doseObjectives`), those the user adds in the dialog
//! (kept by this browser), and their evaluation on the curves of a report
//! (`core::dvh::objective`).
//!
//! `doseObjectives` is a list of `{ "structure": …, "objectives": […] }`;
//! `structure` is a name or a list of names, compared without case, where
//! `*` stands for any characters and `?` for one (`"PTV*"`,
//! `["Moelle", "SpinalCord"]`). A rule whose pattern or objectives are
//! invalid is left out and reported by the configuration banner.

use oxideviewer_core::dvh::objective::{self, DoseContext, Evaluation, Objective};
use serde::{Deserialize, Serialize};

use crate::dvh::DvhReport;
use crate::i18n::{tr, trf};

/// `structure` of a rule: one pattern or several.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Patterns {
    One(String),
    Many(Vec<String>),
}

impl Patterns {
    fn list(&self) -> Vec<String> {
        match self {
            Patterns::One(p) => vec![p.clone()],
            Patterns::Many(list) => list.clone(),
        }
    }
}

/// One rule of `doseObjectives`, as written.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ObjectiveRuleConfig {
    pub structure: Patterns,
    pub objectives: Vec<String>,
}

/// A valid rule: the structures it applies to and its objectives.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectiveRule {
    /// Name patterns, lower case.
    patterns: Vec<String>,
    /// Each objective as written and as read.
    pub objectives: Vec<(String, Objective)>,
}

impl ObjectiveRule {
    /// Whether the rule applies to the structure `name`.
    pub fn applies_to(&self, name: &str) -> bool {
        let name = name.trim().to_lowercase();
        self.patterns.iter().any(|p| glob(p, &name))
    }
}

/// Whether `name` matches `pattern` (`*`: any characters, `?`: one).
fn glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    // Greedy match with backtracking on the last `*`: linear in practice,
    // never exponential.
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// The valid rules of `doseObjectives`, and why the others were left out.
pub fn configured(rules: &[ObjectiveRuleConfig]) -> (Vec<ObjectiveRule>, Vec<String>) {
    let mut valid = Vec::new();
    let mut errors = Vec::new();
    for (k, rule) in rules.iter().enumerate() {
        let patterns: Vec<String> = rule
            .structure
            .list()
            .iter()
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        let rule_name = || {
            let names = rule.structure.list().join(", ");
            if names.trim().is_empty() {
                trf("règle {n}", &[("n", (k + 1).to_string())])
            } else {
                names
            }
        };
        if patterns.is_empty() {
            errors.push(trf(
                "doseObjectives : la règle {n} ne nomme aucune structure",
                &[("n", (k + 1).to_string())],
            ));
            continue;
        }
        let mut objectives = Vec::new();
        let mut bad = false;
        for text in &rule.objectives {
            match objective::parse(text) {
                Ok(o) => objectives.push((text.trim().to_owned(), o)),
                Err(e) => {
                    bad = true;
                    errors.push(trf(
                        "doseObjectives : « {o} » ({s}) refusé, {e}",
                        &[
                            ("o", text.clone()),
                            ("s", rule_name()),
                            ("e", tr(e.message()).to_owned()),
                        ],
                    ));
                }
            }
        }
        // A rule is kept whole or not at all: half a list of objectives
        // would read as « all met ».
        if !bad && !objectives.is_empty() {
            valid.push(ObjectiveRule {
                patterns,
                objectives,
            });
        }
    }
    (valid, errors)
}

/// An objective the user added in the dialog, for one structure name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserObjective {
    pub structure: String,
    pub objective: String,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const STORAGE_KEY: &str = "oxideviewer.doseObjectives";

/// The user's objectives from a stored text (invalid entries dropped).
pub fn from_stored(text: &str) -> Vec<UserObjective> {
    serde_json::from_str::<Vec<UserObjective>>(text)
        .unwrap_or_default()
        .into_iter()
        .filter(|u| !u.structure.trim().is_empty() && objective::parse(&u.objective).is_ok())
        .collect()
}

/// The user's objectives kept by this browser.
pub fn load_user() -> Vec<UserObjective> {
    #[cfg(target_arch = "wasm32")]
    {
        let stored = leptos::prelude::window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(STORAGE_KEY).ok().flatten());
        if let Some(text) = stored {
            return from_stored(&text);
        }
    }
    Vec::new()
}

/// Keeps the user's objectives in this browser.
pub fn save_user(list: &[UserObjective]) {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = leptos::prelude::window().local_storage().ok().flatten() {
        let _ = storage.set_item(
            STORAGE_KEY,
            &serde_json::to_string(list).unwrap_or_default(),
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = list;
}

/// Where an objective of the dialog comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectiveOrigin {
    Config,
    /// Index in the user's list.
    User(usize),
}

/// Outcome of an objective, for the badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Passed,
    Failed,
    NotEvaluable,
}

impl Verdict {
    /// Stable key (`data-status`, CSS class).
    pub fn key(self) -> &'static str {
        match self {
            Verdict::Passed => "passed",
            Verdict::Failed => "failed",
            Verdict::NotEvaluable => "unknown",
        }
    }

    /// French label (translate with `tr`).
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Passed => "Conforme",
            Verdict::Failed => "Non conforme",
            Verdict::NotEvaluable => "Non évaluable",
        }
    }
}

/// One objective of the dialog, checked on one structure of the report.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectiveRow {
    /// Index of the structure in the report's rows.
    pub row: usize,
    pub structure: String,
    pub color: [u8; 3],
    pub objective: Objective,
    pub origin: ObjectiveOrigin,
    /// The evaluation, or why there is none (translated).
    pub result: Result<Evaluation, String>,
}

impl ObjectiveRow {
    pub fn verdict(&self) -> Verdict {
        match &self.result {
            Ok(e) if e.passed => Verdict::Passed,
            Ok(_) => Verdict::Failed,
            Err(_) => Verdict::NotEvaluable,
        }
    }

    /// Value obtained, with its unit (`–` when not evaluable).
    pub fn value_text(&self) -> String {
        match &self.result {
            Ok(e) => format!("{:.2} {}", e.value, e.unit.symbol()),
            Err(_) => "–".into(),
        }
    }

    /// Margin to the limit, signed (`+` inside it), with its unit.
    pub fn margin_text(&self) -> String {
        match &self.result {
            Ok(e) => {
                let margin = if e.margin.abs() < 0.005 {
                    0.0
                } else {
                    e.margin
                };
                format!("{margin:+.2} {}", e.unit.symbol())
            }
            Err(_) => "–".into(),
        }
    }

    /// The badge's text, with why for a non-evaluable objective.
    pub fn verdict_text(&self) -> String {
        match &self.result {
            Err(why) => format!("{} : {why}", tr(Verdict::NotEvaluable.label())),
            Ok(_) => tr(self.verdict().label()).to_owned(),
        }
    }
}

/// What the doses of `report` can be compared with.
pub fn context_of(report: &DvhReport) -> DoseContext {
    DoseContext {
        absolute: report.unit == "Gy",
        reference_gy: report.reference.as_ref().map(|r| r.gy),
    }
}

/// The objectives of `rules` and `user` checked on the structures of
/// `report` they apply to, by structure then in the order they were given;
/// an objective given twice for a structure appears once.
pub fn objective_rows(
    report: &DvhReport,
    rules: &[ObjectiveRule],
    user: &[UserObjective],
) -> Vec<ObjectiveRow> {
    let context = context_of(report);
    let mut out = Vec::new();
    for (i, row) in report.rows.iter().enumerate() {
        let mut wanted: Vec<(Objective, ObjectiveOrigin)> = Vec::new();
        for rule in rules.iter().filter(|r| r.applies_to(&row.name)) {
            for (_, o) in &rule.objectives {
                wanted.push((*o, ObjectiveOrigin::Config));
            }
        }
        let name = row.name.trim().to_lowercase();
        for (k, u) in user.iter().enumerate() {
            if u.structure.trim().to_lowercase() == name
                && let Ok(o) = objective::parse(&u.objective)
            {
                wanted.push((o, ObjectiveOrigin::User(k)));
            }
        }
        let mut seen: Vec<Objective> = Vec::new();
        for (o, origin) in wanted {
            if seen.contains(&o) {
                continue;
            }
            seen.push(o);
            let result = match &row.dvh {
                Ok(dvh) => {
                    objective::evaluate(&o, dvh, &context).map_err(|e| tr(e.message()).to_owned())
                }
                Err(e) => Err(trf("HDV indisponible ({e})", &[("e", e.clone())])),
            };
            out.push(ObjectiveRow {
                row: i,
                structure: row.name.clone(),
                color: row.color,
                objective: o,
                origin,
                result,
            });
        }
    }
    out
}

/// Number of objectives met, not met and not evaluable.
pub fn tally(rows: &[ObjectiveRow]) -> (usize, usize, usize) {
    rows.iter()
        .fold((0, 0, 0), |(p, f, u), r| match r.verdict() {
            Verdict::Passed => (p + 1, f, u),
            Verdict::Failed => (p, f + 1, u),
            Verdict::NotEvaluable => (p, f, u + 1),
        })
}

/// The objectives as a second CSV block (after a blank line), empty without
/// objectives.
pub fn objectives_csv(rows: &[ObjectiveRow]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "\n{};{};{};{};{};{};{}\n",
        tr("Structure"),
        tr("Objectif"),
        tr("Valeur"),
        tr("Limite"),
        tr("Unité"),
        tr("Marge"),
        tr("Résultat"),
    );
    for row in rows {
        let name = crate::format::csv_field(&row.structure);
        let objective = crate::format::csv_field(&row.objective.to_string());
        let verdict = crate::format::csv_field(&row.verdict_text());
        match &row.result {
            Ok(e) => out.push_str(&format!(
                "{name};{objective};{:.2};{};{};{:+.2};{verdict}\n",
                e.value,
                objective::number_text(e.limit),
                e.unit.symbol(),
                e.margin,
            )),
            Err(_) => out.push_str(&format!("{name};{objective};;;;;{verdict}\n")),
        }
    }
    out
}

/// The reference dose line of the « Objectifs » tab.
pub fn reference_text(report: &DvhReport) -> String {
    match &report.reference {
        Some(r) => trf(
            "Dose de référence des objectifs en % : {d} Gy ({s}).",
            &[
                ("d", objective::number_text(r.gy)),
                ("s", r.source.clone()),
            ],
        ),
        None => tr(
            "Pas de dose de prescription : les objectifs en % de la dose ne sont pas évaluables (saisir une dose de référence dans l'onglet Dose).",
        )
        .to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvh::{DvhReference, DvhRow, DvhSource, DvhView};
    use crate::i18n::{Lang, set_lang};
    use oxideviewer_core::dvh::{Dvh, DvhStats};

    fn dvh(max: f64) -> Dvh {
        Dvh {
            dose: vec![0.0, max / 2.0, max],
            percent: vec![100.0, 50.0, 0.0],
            stats: DvhStats {
                volume_cm3: Some(100.0),
                min: 0.0,
                mean: max / 2.0,
                max,
                d98: max * 0.01,
                d95: max * 0.025,
                d50: max / 2.0,
                d2: max * 0.99,
            },
        }
    }

    fn report() -> DvhReport {
        DvhReport {
            title: String::new(),
            subtitle: String::new(),
            source: DvhSource::Computed,
            view: DvhView::Chart,
            unit: "Gy".into(),
            reference: Some(DvhReference {
                gy: 60.0,
                source: "prescription".into(),
            }),
            rows: vec![
                DvhRow {
                    roi: Some(1),
                    name: "Corps".into(),
                    color: [0, 255, 0],
                    dvh: Ok(dvh(66.0)),
                },
                DvhRow {
                    roi: Some(2),
                    name: "PTV_60".into(),
                    color: [255, 0, 0],
                    dvh: Ok(dvh(40.0)),
                },
                DvhRow {
                    roi: Some(9),
                    name: "Moelle".into(),
                    color: [0, 0, 255],
                    dvh: Err("HDV sans données".into()),
                },
            ],
        }
    }

    fn rules(json: serde_json::Value) -> (Vec<ObjectiveRule>, Vec<String>) {
        configured(&serde_json::from_value::<Vec<ObjectiveRuleConfig>>(json).unwrap())
    }

    #[test]
    fn patterns_match_names_without_case() {
        assert!(glob("ptv*", "ptv_60"));
        assert!(glob("*cord", "spinalcord"));
        assert!(glob("lung?l", "lung_l"));
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("a*b*c", "axxbyy"));
        assert!(!glob("ptv", "ptv_60"));
        assert!(glob("*", ""));
        let (valid, errors) = rules(serde_json::json!([
            {"structure": ["Moelle", "SpinalCord"], "objectives": ["Dmax<45Gy"]},
            {"structure": "PTV*", "objectives": ["D95%>=95%", "Dmax<107%"]}
        ]));
        assert!(errors.is_empty());
        assert!(valid[0].applies_to(" moelle "));
        assert!(valid[0].applies_to("SPINALCORD"));
        assert!(!valid[0].applies_to("Moelle PRV"));
        assert!(valid[1].applies_to("ptv_60"));
    }

    #[test]
    fn invalid_rules_are_left_out_and_reported() {
        set_lang(Lang::Fr);
        let (valid, errors) = rules(serde_json::json!([
            {"structure": "GTV", "objectives": ["D95%>=50Gy", "D95<50Gy"]},
            {"structure": "  ", "objectives": ["Dmax<45Gy"]},
            {"structure": "Corps", "objectives": []},
            {"structure": "Corps", "objectives": ["Dmax<60Gy"]}
        ]));
        assert_eq!(valid.len(), 1);
        assert!(valid[0].applies_to("Corps"));
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].contains("« D95<50Gy » (GTV)"), "{errors:?}");
        assert!(errors[0].contains("unité de volume"), "{errors:?}");
        assert!(errors[1].contains("règle 2"), "{errors:?}");
    }

    #[test]
    fn objectives_are_checked_on_the_structures_they_name() {
        set_lang(Lang::Fr);
        let (valid, _) = rules(serde_json::json!([
            {"structure": "Corps", "objectives": ["Dmax<60Gy", "Dmean<40Gy"]},
            {"structure": ["PTV*", "Moelle"], "objectives": ["Dmax<=105%"]}
        ]));
        let user = vec![
            UserObjective {
                structure: "corps".into(),
                objective: "Dmax < 60 Gy".into(),
            },
            UserObjective {
                structure: "PTV_60".into(),
                objective: "V20Gy>=40%".into(),
            },
            UserObjective {
                structure: "Absente".into(),
                objective: "Dmax<1Gy".into(),
            },
        ];
        let rows = objective_rows(&report(), &valid, &user);
        let summary: Vec<(String, String, Verdict, ObjectiveOrigin)> = rows
            .iter()
            .map(|r| {
                (
                    r.structure.clone(),
                    r.objective.to_string(),
                    r.verdict(),
                    r.origin,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                // The user's « Dmax < 60 Gy » repeats the configured one.
                (
                    "Corps".into(),
                    "Dmax < 60 Gy".into(),
                    Verdict::Failed,
                    ObjectiveOrigin::Config
                ),
                (
                    "Corps".into(),
                    "Dmean < 40 Gy".into(),
                    Verdict::Passed,
                    ObjectiveOrigin::Config
                ),
                (
                    "PTV_60".into(),
                    "Dmax ≤ 105 %".into(),
                    Verdict::Passed,
                    ObjectiveOrigin::Config
                ),
                (
                    "PTV_60".into(),
                    "V20Gy ≥ 40 %".into(),
                    Verdict::Passed,
                    ObjectiveOrigin::User(1)
                ),
                (
                    "Moelle".into(),
                    "Dmax ≤ 105 %".into(),
                    Verdict::NotEvaluable,
                    ObjectiveOrigin::Config
                ),
            ]
        );
        assert_eq!(tally(&rows), (3, 1, 1));
        assert_eq!(rows[0].value_text(), "66.00 Gy");
        assert_eq!(rows[0].margin_text(), "-6.00 Gy");
        assert_eq!(rows[2].value_text(), "66.67 %");
        assert_eq!(rows[3].margin_text(), "+10.00 %");
        assert_eq!(
            rows[4].verdict_text(),
            "Non évaluable : HDV indisponible (HDV sans données)"
        );
        // Without a prescription, objectives in % of the dose say why.
        let no_reference = DvhReport {
            reference: None,
            ..report()
        };
        let rows = objective_rows(&no_reference, &valid, &[]);
        assert_eq!(rows[2].verdict(), Verdict::NotEvaluable);
        assert!(rows[2].verdict_text().contains("dose de référence"));
        assert!(reference_text(&no_reference).contains("onglet Dose"));
        assert!(reference_text(&report()).contains("60 Gy (prescription)"));
        // A relative dose: nothing is evaluable.
        let relative = DvhReport {
            unit: "rel.".into(),
            ..report()
        };
        assert!(
            objective_rows(&relative, &valid, &[])
                .iter()
                .all(|r| r.verdict() == Verdict::NotEvaluable)
        );
    }

    #[test]
    fn csv_block_of_the_objectives() {
        set_lang(Lang::Fr);
        let (valid, _) = rules(serde_json::json!([
            {"structure": ["Corps", "Moelle"], "objectives": ["Dmax<60Gy"]}
        ]));
        let rows = objective_rows(&report(), &valid, &[]);
        assert_eq!(
            objectives_csv(&rows),
            "\nStructure;Objectif;Valeur;Limite;Unité;Marge;Résultat\n\
             Corps;Dmax < 60 Gy;66.00;60;Gy;-6.00;Non conforme\n\
             Moelle;Dmax < 60 Gy;;;;;Non évaluable : HDV indisponible (HDV sans données)\n"
        );
        assert_eq!(objectives_csv(&[]), "");
    }

    #[test]
    fn stored_objectives_round_trip_and_drop_invalid_ones() {
        let list = vec![
            UserObjective {
                structure: "GTV".into(),
                objective: "D95%>=50Gy".into(),
            },
            UserObjective {
                structure: "GTV".into(),
                objective: "n'importe quoi".into(),
            },
        ];
        let text = serde_json::to_string(&list).unwrap();
        assert_eq!(from_stored(&text), list[..1]);
        assert_eq!(from_stored("pas du json"), Vec::new());
    }
}
