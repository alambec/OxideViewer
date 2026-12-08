//! Lung-RADS of the segments of a workflow that declares `lungRads`
//! (BF-21): the category `core::lung_rads::assess` proposes from a
//! segment's answers and measurements, the reader's choice that overrides
//! it (`SegmentationState::lung_rads`, absent = the proposal), why it is
//! proposed in the interface's words, and what a segment's measurement
//! group of the questionnaire SR holds besides the answers.
//!
//! The proposal is never stored: it is recomputed from the answers and the
//! measurements, so a changed answer changes it while a reader's choice
//! stays. Only the retained category (the choice, else a proposed
//! category) is written, flagged when it is the reader's choice; a segment
//! the grid does not class (thin-walled cyst, cyst with opacity, a missing
//! answer or size) gets none unless the reader chose one. What a stored
//! report holds is compared with what one written now would
//! ([`ReportedExtra`], [`extras_now`]): a difference means saving again.

use std::collections::BTreeMap;

use oxideviewer_core::lung_rads::{
    Category, LungRadsConfig, Missing, Proposal, Reason, assess, category_from_group,
    category_item, chosen_in_group, chosen_item, exam_category, size_of,
};
use oxideviewer_core::questionnaire::{Answers, Questionnaire, code_key};
use oxideviewer_core::seg::metrics::{SegmentMetrics, report_items};
use oxideviewer_core::sr::{ContentItem, ContentValue};

use crate::i18n::{Lang, translate};
use crate::segment_metrics::number_text;

/// The category whose label (`"4B"`) is `label`.
pub fn category_of_label(label: &str) -> Option<Category> {
    Category::ALL.into_iter().find(|c| c.label() == label)
}

/// The category the grid proposes for a segment answered `answers` and
/// measured `metrics` (`None`: nothing painted yet).
pub fn propose(
    config: &LungRadsConfig,
    answers: &Answers,
    metrics: Option<&SegmentMetrics>,
) -> Proposal {
    assess(config, answers, metrics.and_then(size_of).as_ref())
}

/// The category kept for a segment: the reader's choice, else the proposed
/// one; none when the grid does not class it and the reader did not.
pub fn retained(proposal: &Proposal, choice: Option<Category>) -> Option<Category> {
    choice.or(match proposal {
        Proposal::Category { category, .. } => Some(*category),
        _ => None,
    })
}

/// `data-proposed` of the questionnaire's Lung-RADS block: the proposed
/// category's label, or `missing`, `unclassified`, `reader`.
pub fn proposed_attr(proposal: &Proposal) -> &'static str {
    match proposal {
        Proposal::Category { category, .. } => category.label(),
        Proposal::Unclassified => "unclassified",
        Proposal::ReaderDecides => "reader",
        Proposal::Missing(_) => "missing",
    }
}

/// Retained category of every characterised segment that has one.
pub fn retained_categories(
    config: &LungRadsConfig,
    answers: &BTreeMap<u8, Answers>,
    choices: &BTreeMap<u8, Category>,
    metrics: &BTreeMap<u8, SegmentMetrics>,
) -> BTreeMap<u8, Category> {
    answers
        .iter()
        .filter_map(|(n, a)| {
            let proposal = propose(config, a, metrics.get(n));
            Some((*n, retained(&proposal, choices.get(n).copied())?))
        })
        .collect()
}

/// Category of the exam: the highest retained one (EF-21.6).
pub fn exam(retained: &BTreeMap<u8, Category>) -> Option<Category> {
    exam_category(&retained.values().copied().collect::<Vec<_>>())
}

/// The text of the question `key` of `questionnaire`, else the key.
fn question_text(questionnaire: &Questionnaire, key: &str) -> String {
    questionnaire
        .questions
        .iter()
        .find(|q| q.key() == key)
        .map_or_else(|| key.to_owned(), |q| q.text().to_owned())
}

fn fill(template: &str, args: &[(&str, String)]) -> String {
    args.iter()
        .fold(template.to_owned(), |text, (name, value)| {
            text.replace(&format!("{{{name}}}"), value)
        })
}

/// Why the grid proposes what it does, or what it lacks (EF-21.3), in
/// `lang`: « solide, Ø moyen 9,2 mm ; spiculé », « pas de proposition :
/// « … » sans réponse ».
pub fn reason_text(
    config: &LungRadsConfig,
    questionnaire: &Questionnaire,
    answers: &Answers,
    proposal: &Proposal,
    metrics: Option<&SegmentMetrics>,
    lang: Lang,
) -> String {
    let tr = |text: &'static str| translate(lang, text);
    let mm = |v: f64| number_text(v, 1, false, lang);
    let mut parts: Vec<String> = Vec::new();
    match proposal {
        Proposal::Category { basis, .. } => {
            parts.push(match &basis.reason {
                Reason::BenignCalcification => tr("calcification bénigne").into(),
                Reason::Fat => tr("graisse").into(),
                Reason::Solid { mean_mm } => {
                    fill(tr("solide, Ø moyen {d} mm"), &[("d", mm(*mean_mm))])
                }
                Reason::Juxtapleural { mean_mm } => {
                    fill(tr("juxtapleural, Ø moyen {d} mm"), &[("d", mm(*mean_mm))])
                }
                Reason::AirwaySubsegmental => tr("voie aérienne sous-segmentaire").into(),
                Reason::AirwaySegmental => tr("voie aérienne segmentaire ou plus proximale").into(),
                Reason::PartSolid {
                    total_mm,
                    solid_mm: Some(solid),
                } => fill(
                    tr("partiellement solide, Ø moyen {d} mm, composante solide Ø {s} mm"),
                    &[("d", mm(*total_mm)), ("s", mm(*solid))],
                ),
                Reason::PartSolid {
                    total_mm,
                    solid_mm: None,
                } => fill(
                    tr("partiellement solide, Ø moyen {d} mm"),
                    &[("d", mm(*total_mm))],
                ),
                Reason::NonSolid { mean_mm } => {
                    fill(tr("non solide, Ø moyen {d} mm"), &[("d", mm(*mean_mm))])
                }
                Reason::ThickWalledCyst => tr("kyste à paroi épaisse").into(),
                Reason::MultilocularCyst => tr("kyste multiloculaire").into(),
            });
            if basis.spiculated {
                parts.push(tr("spiculé").into());
            }
            if metrics.is_some_and(|m| m.components_on_axis_slice > 1) {
                parts.push(
                    tr("plusieurs morceaux sur la coupe du grand axe, mesurés ensemble").into(),
                );
            }
            if !basis.assumed_no.is_empty() {
                let questions = basis
                    .assumed_no
                    .iter()
                    .map(|k| fill(tr("« {q} »"), &[("q", question_text(questionnaire, k))]))
                    .collect::<Vec<_>>()
                    .join(", ");
                parts.push(fill(
                    tr("sans réponse, compté « non » : {questions}"),
                    &[("questions", questions)],
                ));
            }
        }
        Proposal::Unclassified => {
            parts.push(tr("kyste à paroi fine uniloculaire : non classé dans Lung-RADS").into())
        }
        Proposal::ReaderDecides => {
            let cyst = answers
                .choices
                .get(&config.finding)
                .is_some_and(|c| code_key(c) == config.cyst);
            parts.push(
                tr(if cyst {
                    "kyste avec opacité : à classer par le lecteur"
                } else {
                    "constat hors de la grille : à classer par le lecteur"
                })
                .into(),
            );
        }
        Proposal::Missing(missing) => parts.push(match missing {
            Missing::Finding => tr("pas de proposition : type de constat sans réponse").into(),
            Missing::Answer(key) => fill(
                tr("pas de proposition : « {q} » sans réponse"),
                &[("q", question_text(questionnaire, key))],
            ),
            Missing::Size if metrics.is_none() => {
                tr("pas de proposition : segment vide, sans taille").into()
            }
            Missing::Size => {
                tr("pas de proposition : taille en pixels seulement (série sans géométrie)").into()
            }
            Missing::SolidComponent => {
                tr("pas de proposition : composante solide inconnue (valeurs en attente)").into()
            }
        }),
    }
    parts.join(" ; ")
}

/// Items of a segment's measurement group besides its answers: the
/// measurements (`metrics`, of a series of `modality` and value `unit`),
/// then, with Lung-RADS, the retained category; no category item when the
/// grid does not class the segment and the reader chose none. A category
/// the reader chose (equal to the proposal or not) is flagged
/// (`core::lung_rads::chosen_item`), so that it comes back as their choice.
pub fn report_extra(
    metrics: Option<&SegmentMetrics>,
    modality: &str,
    unit: &str,
    lung_rads: Option<(&LungRadsConfig, &Answers, Option<Category>)>,
) -> Vec<ContentItem> {
    let mut items = metrics
        .map(|m| report_items(m, modality, unit))
        .unwrap_or_default();
    if let Some((config, answers, choice)) = lung_rads
        && let Some(category) = retained(&propose(config, answers, metrics), choice)
    {
        items.push(category_item(config, category));
        if choice.is_some() {
            items.push(chosen_item());
        }
    }
    items
}

/// The reader's choice a report's measurement group gives back: its
/// category when flagged as the reader's, else none (the category written
/// was a proposal, which follows the answers and measurements from then
/// on). Never decided from what the grid proposes when the report is
/// read: the values of the slices may not be decoded yet.
pub fn choice_from_group(config: &LungRadsConfig, group: &ContentItem) -> Option<Category> {
    chosen_in_group(group)
        .then(|| category_from_group(config, group))
        .flatten()
}

/// What a segment's measurement group holds besides its answers, to tell
/// whether a report written now would say the same: its category and its
/// measurements (NUM items by concept).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReportedExtra {
    pub category: Option<Category>,
    /// Value of each NUM item, by code key of its concept.
    pub measurements: BTreeMap<String, f64>,
}

impl ReportedExtra {
    /// Read from the items of a group (or those [`report_extra`] gives):
    /// answers (CODE items of other schemes), comment and flag aside.
    pub fn from_items(items: &[ContentItem]) -> ReportedExtra {
        let mut extra = ReportedExtra::default();
        for item in items {
            match (&item.concept, &item.value) {
                (Some(concept), ContentValue::Num(value, _)) => {
                    extra.measurements.insert(code_key(concept), *value);
                }
                (_, ContentValue::Code(code)) => {
                    if let Some(category) = Category::from_code(code) {
                        extra.category = Some(category);
                    }
                }
                _ => {}
            }
        }
        extra
    }

    /// Same category and measurements, values equal but for the rounding of
    /// their decimal strings in the report.
    pub fn same_as(&self, other: &ReportedExtra) -> bool {
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-3 * a.abs().max(b.abs()).max(1.0);
        self.category == other.category
            && self.measurements.len() == other.measurements.len()
            && self
                .measurements
                .iter()
                .all(|(k, a)| other.measurements.get(k).is_some_and(|b| close(*a, *b)))
    }
}

/// What a report written now would hold for each characterised segment
/// (`answers`), with the reader's `choices`, the `metrics` of the layer
/// and Lung-RADS `config`; `None` while the values of a measured segment
/// are pending on a series that has values (`values`): not known yet.
pub fn extras_now(
    answers: &BTreeMap<u8, Answers>,
    choices: &BTreeMap<u8, Category>,
    metrics: &BTreeMap<u8, SegmentMetrics>,
    values: bool,
    modality: &str,
    unit: &str,
    config: Option<&LungRadsConfig>,
) -> Option<BTreeMap<u8, ReportedExtra>> {
    answers
        .iter()
        .map(|(n, a)| {
            let m = metrics.get(n);
            if values && m.is_some_and(|m| m.values.is_none() && !m.in_pixels) {
                return None;
            }
            let items = report_extra(
                m,
                modality,
                unit,
                config.map(|c| (c, a, choices.get(n).copied())),
            );
            Some((*n, ReportedExtra::from_items(&items)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::seg::Code;
    use oxideviewer_core::seg::metrics::ValueStats;
    use oxideviewer_core::sr::Relationship;
    use serde_json::Value;

    const CONFIG: &str = include_str!("../public/config.json");

    fn lung() -> (Questionnaire, LungRadsConfig) {
        let config: Value = serde_json::from_str(CONFIG).unwrap();
        let workflow = config["segmentationWorkflows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == "Lung Cancer Screening")
            .unwrap()
            .clone();
        let q = Questionnaire::from_json(&workflow["characteristicOptionsList"]).unwrap();
        let c = LungRadsConfig::from_json(&workflow["lungRads"], &q).unwrap();
        (q, c)
    }

    /// Answers `finding` and every shown yes/no question « no », then `yes`.
    fn answered(q: &Questionnaire, finding: &str, yes: &[&str]) -> Answers {
        let code = |question: &str, choice: &str| -> Code {
            q.questions
                .iter()
                .find(|x| x.key() == question)
                .and_then(|x| x.choices.iter().find(|c| code_key(&c.code) == choice))
                .map(|c| c.code.clone())
                .unwrap()
        };
        let mut a = Answers::default();
        a.choices
            .insert("SCT-121071".into(), code("SCT-121071", finding));
        let mut a = q.normalize(&a);
        for key in yes {
            a.choices
                .insert((*key).into(), code(key, "RadLex-RID28474"));
        }
        q.normalize(&a)
    }

    fn sphere(mean_mm: f64) -> SegmentMetrics {
        SegmentMetrics {
            voxels: 700,
            volume_mm3: 1414.0,
            long_axis_mm: mean_mm,
            short_axis_mm: mean_mm,
            mean_diameter_mm: mean_mm,
            axis_slice: 45,
            components_on_axis_slice: 1,
            values: Some(ValueStats {
                mean: 1000.0,
                std_dev: 0.0,
                min: 1000.0,
                max: 1000.0,
            }),
            solid: None,
            in_pixels: false,
        }
    }

    const SOLID: &str = "RadLex-RID50151";
    const CYST: &str = "ParadimLungScreening2025-107";
    const SPICULATION: &str = "ParadimLungScreening2025-114";
    const OPACITY: &str = "ParadimLungScreening2025-112";

    fn categories(items: &[ContentItem], config: &LungRadsConfig) -> Option<Category> {
        let group = ContentItem {
            children: items.to_vec(),
            ..ContentItem::new(
                Relationship::Contains,
                Code::new("125007", "DCM", "Measurement Group"),
                ContentValue::Container,
            )
        };
        category_from_group(config, &group)
    }

    #[test]
    fn a_30_mm_solid_nodule_is_4b_and_4x_spiculated() {
        let (q, c) = lung();
        let m = sphere(31.4);
        let plain = propose(&c, &answered(&q, SOLID, &[]), Some(&m));
        assert_eq!(proposed_attr(&plain), "4B");
        let spiculated = propose(&c, &answered(&q, SOLID, &[SPICULATION]), Some(&m));
        assert_eq!(proposed_attr(&spiculated), "4X");
        let text = reason_text(
            &c,
            &q,
            &answered(&q, SOLID, &[SPICULATION]),
            &spiculated,
            Some(&m),
            Lang::Fr,
        );
        assert_eq!(text, "solide, Ø moyen 31,4 mm ; spiculé");
        let english = reason_text(
            &c,
            &q,
            &answered(&q, SOLID, &[]),
            &plain,
            Some(&m),
            Lang::En,
        );
        assert_eq!(english, "solid, mean Ø 31.4 mm");
    }

    #[test]
    fn the_readers_choice_wins_over_the_proposal() {
        let (q, c) = lung();
        let m = sphere(31.4);
        let a = answered(&q, SOLID, &[]);
        let p = propose(&c, &a, Some(&m));
        assert_eq!(retained(&p, None), Some(Category::C4B));
        assert_eq!(retained(&p, Some(Category::C3)), Some(Category::C3));
        let mut answers = BTreeMap::new();
        answers.insert(1, a.clone());
        answers.insert(2, answered(&q, CYST, &[OPACITY]));
        let mut metrics = BTreeMap::new();
        metrics.insert(1, m.clone());
        metrics.insert(2, sphere(8.0));
        let mut choices = BTreeMap::new();
        let all = retained_categories(&c, &answers, &choices, &metrics);
        assert_eq!(all.into_iter().collect::<Vec<_>>(), [(1, Category::C4B)]);
        choices.insert(1, Category::C3);
        let all = retained_categories(&c, &answers, &choices, &metrics);
        assert_eq!(exam(&all), Some(Category::C3));
        choices.insert(2, Category::C4A);
        let all = retained_categories(&c, &answers, &choices, &metrics);
        assert_eq!(exam(&all), Some(Category::C4A));
        assert_eq!(exam(&BTreeMap::new()), None);
    }

    /// A cyst with opacity: the reader classes it, and nothing of a
    /// category is written until they do (BF-21, e2e case 6).
    #[test]
    fn no_category_item_for_a_cyst_with_opacity() {
        let (q, c) = lung();
        let m = sphere(8.0);
        let a = answered(&q, CYST, &[OPACITY]);
        let p = propose(&c, &a, Some(&m));
        assert_eq!(proposed_attr(&p), "reader");
        assert_eq!(
            reason_text(&c, &q, &a, &p, Some(&m), Lang::Fr),
            "kyste avec opacité : à classer par le lecteur"
        );
        let items = report_extra(Some(&m), "CT", "HU", Some((&c, &a, None)));
        assert_eq!(categories(&items, &c), None);
        // The measurements are written all the same.
        assert_eq!(items.len(), report_items(&m, "CT", "HU").len());
        // Chosen by the reader: written.
        let items = report_extra(Some(&m), "CT", "HU", Some((&c, &a, Some(Category::C4A))));
        assert_eq!(categories(&items, &c), Some(Category::C4A));
        // A proposed category is written.
        let solid = answered(&q, SOLID, &[]);
        let items = report_extra(Some(&m), "CT", "HU", Some((&c, &solid, None)));
        assert_eq!(categories(&items, &c), Some(Category::C4A));
        // Without Lung-RADS: the measurements only.
        let items = report_extra(Some(&m), "CT", "HU", None);
        assert_eq!(categories(&items, &c), None);
        assert!(report_extra(None, "CT", "HU", Some((&c, &a, None))).is_empty());
    }

    #[test]
    fn what_is_missing_is_said() {
        let (q, c) = lung();
        let empty = propose(&c, &Answers::default(), None);
        assert_eq!(proposed_attr(&empty), "missing");
        assert_eq!(
            reason_text(&c, &q, &Answers::default(), &empty, None, Lang::Fr),
            "pas de proposition : type de constat sans réponse"
        );
        let a = answered(&q, SOLID, &[]);
        let no_size = propose(&c, &a, None);
        assert_eq!(
            reason_text(&c, &q, &a, &no_size, None, Lang::Fr),
            "pas de proposition : segment vide, sans taille"
        );
        let pixels = SegmentMetrics {
            in_pixels: true,
            ..sphere(10.0)
        };
        let p = propose(&c, &a, Some(&pixels));
        assert_eq!(
            reason_text(&c, &q, &a, &p, Some(&pixels), Lang::Fr),
            "pas de proposition : taille en pixels seulement (série sans géométrie)"
        );
        // Thin-walled unilocular cyst.
        let cyst = answered(&q, CYST, &[]);
        let p = propose(&c, &cyst, Some(&sphere(10.0)));
        assert_eq!(proposed_attr(&p), "unclassified");
        assert_eq!(retained(&p, None), None);
    }

    #[test]
    fn unanswered_questions_counted_no_are_named() {
        let (q, c) = lung();
        let mut a = answered(&q, SOLID, &[]);
        a.choices.remove(SPICULATION);
        let m = sphere(31.4);
        let p = propose(&c, &a, Some(&m));
        assert_eq!(proposed_attr(&p), "4B");
        let text = reason_text(&c, &q, &a, &p, Some(&m), Lang::Fr);
        assert_eq!(
            text,
            "solide, Ø moyen 31,4 mm ; sans réponse, compté « non » : « spiculation »"
        );
        let two = SegmentMetrics {
            components_on_axis_slice: 2,
            ..m
        };
        assert!(reason_text(&c, &q, &a, &p, Some(&two), Lang::Fr).contains("plusieurs morceaux"));
    }

    fn group_of(items: Vec<ContentItem>) -> ContentItem {
        ContentItem {
            children: items,
            ..ContentItem::new(
                Relationship::Contains,
                Code::new("125007", "DCM", "Measurement Group"),
                ContentValue::Container,
            )
        }
    }

    /// Only a category the reader chose is flagged, and only a flagged one
    /// comes back as a choice: a proposal written down stays a proposal,
    /// whatever the grid proposes when the report is read (values pending).
    #[test]
    fn a_reported_category_is_a_choice_only_when_flagged() {
        let (q, c) = lung();
        let m = sphere(31.4);
        let a = answered(&q, SOLID, &[]);
        let proposed = report_extra(Some(&m), "CT", "HU", Some((&c, &a, None)));
        assert!(!proposed.iter().any(|i| i.is(&chosen_concept_for_tests())));
        assert_eq!(choice_from_group(&c, &group_of(proposed)), None);
        // Chosen equal to the proposal: still the reader's.
        for choice in [Category::C3, Category::C4B] {
            let chosen = report_extra(Some(&m), "CT", "HU", Some((&c, &a, Some(choice))));
            assert_eq!(categories(&chosen, &c), Some(choice));
            assert_eq!(choice_from_group(&c, &group_of(chosen)), Some(choice));
        }
        // An older report: a category without the flag is no choice.
        let old = group_of(vec![oxideviewer_core::lung_rads::category_item(
            &c,
            Category::C3,
        )]);
        assert_eq!(choice_from_group(&c, &old), None);
        assert_eq!(category_of_label("4X"), Some(Category::C4X));
        assert_eq!(category_of_label("5"), None);
    }

    fn chosen_concept_for_tests() -> Code {
        Code::new("LRCHOSEN", "99OXIDEVIEWER", "")
    }

    #[test]
    fn what_a_report_holds_is_compared_with_what_it_would_hold_now() {
        let (q, c) = lung();
        let m = sphere(31.4);
        let a = answered(&q, SOLID, &[]);
        let items = report_extra(Some(&m), "CT", "HU", Some((&c, &a, None)));
        let written = ReportedExtra::from_items(&items);
        assert_eq!(written.category, Some(Category::C4B));
        assert_eq!(
            written.measurements.len(),
            report_items(&m, "CT", "HU").len()
        );
        assert!(written.same_as(&ReportedExtra::from_items(&items)));
        // Values read back from decimal strings: a rounding is no change.
        let mut close = m.clone();
        close.volume_mm3 += 1e-7;
        let now = report_extra(Some(&close), "CT", "HU", Some((&c, &a, None)));
        assert!(written.same_as(&ReportedExtra::from_items(&now)));
        // Stored without the density, or with another category: changed.
        let pending = SegmentMetrics {
            values: None,
            ..m.clone()
        };
        let without = report_extra(Some(&pending), "CT", "HU", Some((&c, &a, None)));
        assert!(!ReportedExtra::from_items(&without).same_as(&written));
        let spiculated = answered(&q, SOLID, &[SPICULATION]);
        let other = report_extra(Some(&m), "CT", "HU", Some((&c, &spiculated, None)));
        assert!(!ReportedExtra::from_items(&other).same_as(&written));
        // Read back from a group, answers and flag aside.
        let group = group_of(items);
        assert!(ReportedExtra::from_items(&group.children).same_as(&written));
    }

    #[test]
    fn extras_now_wait_for_the_values_of_every_characterised_segment() {
        let (q, c) = lung();
        let a = answered(&q, SOLID, &[]);
        let answers = BTreeMap::from([(1, a.clone()), (2, a)]);
        let mut metrics = BTreeMap::from([(1, sphere(31.4)), (2, sphere(8.0))]);
        let now = extras_now(
            &answers,
            &BTreeMap::new(),
            &metrics,
            true,
            "CT",
            "HU",
            Some(&c),
        )
        .expect("complete");
        assert_eq!(now.len(), 2);
        assert_eq!(now[&2].category, Some(Category::C4A));
        metrics.get_mut(&2).unwrap().values = None;
        assert!(
            extras_now(
                &answers,
                &BTreeMap::new(),
                &metrics,
                true,
                "CT",
                "HU",
                Some(&c)
            )
            .is_none()
        );
        // Colour frames give no values to wait for.
        assert!(extras_now(&answers, &BTreeMap::new(), &metrics, false, "SM", "", None).is_some());
    }
}
