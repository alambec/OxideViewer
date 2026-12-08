//! Lung-RADS v2022 category proposed for one screening nodule, from the
//! answers of its segment's questionnaire and its size (`seg::metrics`).
//!
//! The grid is the ACR's for an **initial screening without prior exam**
//! (Lung-RADS v2022, release of November 2022): growth, new and stable
//! nodules need a prior exam and are not handled. Which question and which
//! answer plays each role comes from the workflow's configuration
//! (`lungRads`, keys `"<scheme>-<value>"`): no portal code is written here.
//!
//! Order of the grid (first that applies):
//! 1. finding type not answered → [`Missing::Finding`];
//! 2. atypical cyst: with opacity → [`Proposal::ReaderDecides`]; thick-walled
//!    or multilocular → 4A; else (thin-walled unilocular) →
//!    [`Proposal::Unclassified`]; an answer that could change this missing →
//!    [`Missing::Answer`];
//! 3. solid or non-solid: benign calcification or fat → 1;
//! 4. part-solid: total < 6 mm → 2, else solid component < 6 → 3, < 8 → 4A,
//!    else 4B;
//! 5. solid: segmental airway → 4A, subsegmental → 2, juxtapleural < 10 mm
//!    and not spiculated → 2, else < 6 → 2, < 8 → 3, < 15 → 4A, else 4B;
//! 6. non-solid: < 30 mm → 2, else 3;
//! 7. 3, 4A or 4B and spiculated → 4X.
//!
//! A yes/no question without answer at steps 3 to 7 counts as « no », and
//! the basis of the proposal lists it ([`Basis::assumed_no`]).

use serde_json::Value;

use crate::questionnaire::{Answers, Questionnaire, code_from, code_key, stored_as};
use crate::seg::Code;
use crate::seg::metrics::SegmentMetrics;
use crate::sr::{ContentItem, ContentValue, Relationship};

// Thresholds of Lung-RADS v2022 (ACR, November 2022), baseline screening, in
// mm of mean diameter. Checked on 2026-11-18 against the ACR's own table
// (`Lung-RADS-2022.pdf` of acr.org): every value below matches it.

/// Solid nodule: 2 below, 3 from.
pub const SOLID_CAT3_MM: f64 = 6.0;
/// Solid nodule: 4A from.
pub const SOLID_CAT4A_MM: f64 = 8.0;
/// Solid nodule: 4B from.
pub const SOLID_CAT4B_MM: f64 = 15.0;
/// Juxtapleural solid nodule (smooth, oval, lentiform or triangular): 2 below.
pub const JUXTAPLEURAL_CAT2_BELOW_MM: f64 = 10.0;
/// Part-solid nodule: 2 below this total mean diameter.
pub const PART_SOLID_TOTAL_CAT3_MM: f64 = 6.0;
/// Part-solid nodule of total ≥ 6 mm: solid component 3 below, 4A from.
pub const PART_SOLID_COMPONENT_CAT4A_MM: f64 = 6.0;
/// Part-solid nodule: solid component 4B from.
pub const PART_SOLID_COMPONENT_CAT4B_MM: f64 = 8.0;
/// Non-solid nodule (ground glass): 2 below, 3 from.
pub const NON_SOLID_CAT3_MM: f64 = 30.0;

/// Private coding scheme of the categories and of the default concept.
const SCHEME: &str = "99OXIDEVIEWER";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    C0,
    C1,
    C2,
    C3,
    C4A,
    C4B,
    C4X,
}

impl Category {
    pub const ALL: [Category; 7] = [
        Category::C0,
        Category::C1,
        Category::C2,
        Category::C3,
        Category::C4A,
        Category::C4B,
        Category::C4X,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::C0 => "0",
            Category::C1 => "1",
            Category::C2 => "2",
            Category::C3 => "3",
            Category::C4A => "4A",
            Category::C4B => "4B",
            Category::C4X => "4X",
        }
    }

    /// `99OXIDEVIEWER LR<label> "Lung-RADS <label>"`.
    pub fn code(self) -> Code {
        Code::new(
            &format!("LR{}", self.label()),
            SCHEME,
            &format!("Lung-RADS {}", self.label()),
        )
    }

    /// The category of a code written by [`Category::code`] (meaning ignored).
    pub fn from_code(code: &Code) -> Option<Category> {
        if code.scheme != SCHEME {
            return None;
        }
        Category::ALL
            .into_iter()
            .find(|c| code.value.strip_prefix("LR") == Some(c.label()))
    }
}

/// Default concept name of the category item of the SR.
fn default_category_concept() -> Code {
    Code::new("LUNGRADS", SCHEME, "Lung-RADS v2022 assessment category")
}

/// Which question or answer of the questionnaire plays each role, by key
/// `"<scheme>-<value>"` (`lungRads` of a segmentation workflow).
#[derive(Debug, Clone, PartialEq)]
pub struct LungRadsConfig {
    /// Question: type of finding.
    pub finding: String,
    /// Answers of `finding`.
    pub solid: String,
    pub non_solid: String,
    pub cyst: String,
    /// The « yes » answer of every yes/no question below.
    pub yes: String,
    /// Yes/no questions.
    pub part_solid: String,
    pub benign_calcification: String,
    pub fat: String,
    pub juxtapleural: String,
    pub airway_subsegmental: String,
    pub airway_segmental: String,
    pub spiculation: String,
    pub thick_walled_cyst: String,
    pub multilocular_cyst: String,
    pub cyst_opacity: String,
    /// Concept name of the category in the SR.
    pub category_concept: Code,
    /// The workflow's questionnaire, to know which questions are shown.
    questionnaire: Questionnaire,
}

impl LungRadsConfig {
    /// Reads the `lungRads` object of a workflow and checks it against its
    /// questionnaire: every question exists, `solid`, `nonSolid` and `cyst`
    /// are answers of `finding`, `yes` an answer of every yes/no question.
    /// The error names the offending key.
    pub fn from_json(
        value: &Value,
        questionnaire: &Questionnaire,
    ) -> Result<LungRadsConfig, String> {
        if !value.is_object() {
            return Err("lungRads doit être un objet".into());
        }
        let key = |name: &str| -> Result<String, String> {
            value
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("lungRads.{name} manquant ou n'est pas une chaîne"))
        };
        let category_concept = match value.get("categoryConcept") {
            None | Some(Value::Null) => default_category_concept(),
            Some(v) => code_from(v)
                .map(|mut c| {
                    if c.meaning.trim().is_empty() {
                        c.meaning = default_category_concept().meaning;
                    }
                    c
                })
                .filter(|c| {
                    !c.value.is_empty()
                        && !c.scheme.is_empty()
                        && c.value.len() <= 16
                        && c.scheme.len() <= 16
                })
                .ok_or("lungRads.categoryConcept : value et schemeDesignator requis (16 caractères au plus)")?,
        };
        let config = LungRadsConfig {
            finding: key("finding")?,
            solid: key("solid")?,
            non_solid: key("nonSolid")?,
            cyst: key("cyst")?,
            yes: key("yes")?,
            part_solid: key("partSolid")?,
            benign_calcification: key("benignCalcification")?,
            fat: key("fat")?,
            juxtapleural: key("juxtapleural")?,
            airway_subsegmental: key("airwaySubsegmental")?,
            airway_segmental: key("airwaySegmental")?,
            spiculation: key("spiculation")?,
            thick_walled_cyst: key("thickWalledCyst")?,
            multilocular_cyst: key("multilocularCyst")?,
            cyst_opacity: key("cystOpacity")?,
            category_concept,
            questionnaire: questionnaire.clone(),
        };
        // Each role is played by one question or answer only.
        let roles = [
            ("solid", &config.solid),
            ("nonSolid", &config.non_solid),
            ("cyst", &config.cyst),
        ];
        for (i, (name, key)) in roles.iter().enumerate() {
            if let Some((other, _)) = roles[..i].iter().find(|(_, k)| k == key) {
                return Err(format!(
                    "lungRads.{name} : « {key} » est déjà la valeur de lungRads.{other}"
                ));
            }
        }
        let mut seen: Vec<(&str, &str)> = vec![("finding", &config.finding)];
        for (name, key) in config.named_yes_no_questions() {
            if let Some((other, _)) = seen.iter().find(|(_, k)| *k == key) {
                return Err(format!(
                    "lungRads.{name} : « {key} » est déjà la valeur de lungRads.{other}"
                ));
            }
            seen.push((name, key));
        }
        let question = |name: &str, key: &str| {
            questionnaire
                .questions
                .iter()
                .find(|q| q.key() == key)
                .ok_or_else(|| {
                    format!("lungRads.{name} : « {key} » n'est pas une question du questionnaire")
                })
        };
        let finding = question("finding", &config.finding)?;
        for (name, key) in [
            ("solid", &config.solid),
            ("nonSolid", &config.non_solid),
            ("cyst", &config.cyst),
        ] {
            if !finding.choices.iter().any(|c| code_key(&c.code) == *key) {
                return Err(format!(
                    "lungRads.{name} : « {key} » n'est pas un choix de « {} »",
                    finding.text()
                ));
            }
        }
        for (name, key) in config.named_yes_no_questions() {
            let q = question(name, key)?;
            if !q.choices.iter().any(|c| code_key(&c.code) == config.yes) {
                return Err(format!(
                    "lungRads.yes : « {} » n'est pas un choix de « {} » (lungRads.{name})",
                    config.yes,
                    q.text()
                ));
            }
        }
        Ok(config)
    }

    /// The yes/no questions with their `lungRads` key name.
    fn named_yes_no_questions(&self) -> [(&'static str, &str); 10] {
        [
            ("partSolid", &self.part_solid),
            ("benignCalcification", &self.benign_calcification),
            ("fat", &self.fat),
            ("juxtapleural", &self.juxtapleural),
            ("airwaySubsegmental", &self.airway_subsegmental),
            ("airwaySegmental", &self.airway_segmental),
            ("spiculation", &self.spiculation),
            ("thickWalledCyst", &self.thick_walled_cyst),
            ("multilocularCyst", &self.multilocular_cyst),
            ("cystOpacity", &self.cyst_opacity),
        ]
    }

    /// Keys of the yes/no questions the grid reads.
    pub fn yes_no_questions(&self) -> [&str; 10] {
        self.named_yes_no_questions().map(|(_, key)| key)
    }
}

/// Size of a nodule in mm, reported to 0.1 mm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoduleSize {
    pub mean_diameter_mm: f64,
    /// `None` when unknown (not a CT, or values not all decoded yet).
    pub solid_mean_diameter_mm: Option<f64>,
}

/// The size the grid reads, `None` when measured in pixels only (series
/// without geometry). The solid component is left out while the values are
/// pending: some slices are not decoded yet, it may be partial.
pub fn size_of(metrics: &SegmentMetrics) -> Option<NoduleSize> {
    if metrics.in_pixels || !metrics.mean_diameter_mm.is_finite() {
        return None;
    }
    Some(NoduleSize {
        mean_diameter_mm: metrics.mean_diameter_mm,
        solid_mean_diameter_mm: metrics
            .values
            .as_ref()
            .and(metrics.solid.as_ref())
            .map(|s| s.mean_diameter_mm)
            .filter(|d| d.is_finite()),
    })
}

/// Why a category was proposed.
#[derive(Debug, Clone, PartialEq)]
pub enum Reason {
    BenignCalcification,
    Fat,
    Solid {
        mean_mm: f64,
    },
    Juxtapleural {
        mean_mm: f64,
    },
    AirwaySubsegmental,
    AirwaySegmental,
    PartSolid {
        total_mm: f64,
        solid_mm: Option<f64>,
    },
    NonSolid {
        mean_mm: f64,
    },
    ThickWalledCyst,
    MultilocularCyst,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Basis {
    pub reason: Reason,
    /// Raised to 4X by spiculation.
    pub spiculated: bool,
    /// Keys of the yes/no questions read without answer, counted as « no »
    /// (only those the questionnaire shows for the answers).
    pub assumed_no: Vec<String>,
}

/// What the grid needs and lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Missing {
    /// The type of finding is not answered.
    Finding,
    /// This question (key) is not answered.
    Answer(String),
    /// No size in mm (pixels only).
    Size,
    /// The solid component of a part-solid nodule of total ≥ 6 mm is unknown.
    SolidComponent,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Proposal {
    Category {
        category: Category,
        basis: Basis,
    },
    /// Not classified in Lung-RADS (thin-walled unilocular cyst).
    Unclassified,
    /// The grid has no answer (cyst with opacity, unknown finding type): the
    /// reader classes it.
    ReaderDecides,
    Missing(Missing),
}

/// `mm < threshold`, both reported to 0.1 mm as the ACR asks (note 4).
fn below(mm: f64, threshold: f64) -> bool {
    (mm * 10.0).round() < (threshold * 10.0).round()
}

/// Reads yes/no answers, recording those counted as « no » for want of one.
struct Reader<'a> {
    config: &'a LungRadsConfig,
    answers: &'a Answers,
    assumed_no: Vec<String>,
}

impl Reader<'_> {
    fn answer(&self, key: &str) -> Option<bool> {
        self.answers
            .choices
            .get(key)
            .map(|c| code_key(c) == self.config.yes)
    }

    /// The assumed « no » of questions the questionnaire shows for the answers.
    fn shown_assumed_no(&self) -> Vec<String> {
        let q = &self.config.questionnaire;
        let shown: Vec<String> = q
            .visible(self.answers)
            .into_iter()
            .map(|i| q.questions[i].key())
            .collect();
        self.assumed_no
            .iter()
            .filter(|k| shown.contains(k))
            .cloned()
            .collect()
    }

    fn yes(&mut self, key: &str) -> bool {
        self.answer(key).unwrap_or_else(|| {
            if !self.assumed_no.iter().any(|k| k == key) {
                self.assumed_no.push(key.to_owned());
            }
            false
        })
    }
}

fn proposal(
    category: Category,
    reason: Reason,
    spiculated: bool,
    assumed_no: Vec<String>,
) -> Proposal {
    Proposal::Category {
        category,
        basis: Basis {
            reason,
            spiculated,
            assumed_no,
        },
    }
}

/// The category the baseline grid proposes for one segment.
pub fn assess(config: &LungRadsConfig, answers: &Answers, size: Option<&NoduleSize>) -> Proposal {
    let Some(finding) = answers.choices.get(&config.finding) else {
        return Proposal::Missing(Missing::Finding);
    };
    let finding = code_key(finding);
    let mut r = Reader {
        config,
        answers,
        assumed_no: Vec::new(),
    };
    if finding == config.cyst {
        return assess_cyst(&r);
    }
    let solid = finding == config.solid;
    if !solid && finding != config.non_solid {
        return Proposal::ReaderDecides;
    }
    let size = size.filter(|s| s.mean_diameter_mm.is_finite());
    // Step 3.
    if r.yes(&config.benign_calcification) {
        return proposal(
            Category::C1,
            Reason::BenignCalcification,
            false,
            r.shown_assumed_no(),
        );
    }
    if r.yes(&config.fat) {
        return proposal(Category::C1, Reason::Fat, false, r.shown_assumed_no());
    }
    let (category, reason) = if r.yes(&config.part_solid) {
        // Step 4.
        let Some(size) = size else {
            return Proposal::Missing(Missing::Size);
        };
        let total = size.mean_diameter_mm;
        if below(total, PART_SOLID_TOTAL_CAT3_MM) {
            (
                Category::C2,
                Reason::PartSolid {
                    total_mm: total,
                    solid_mm: size.solid_mean_diameter_mm,
                },
            )
        } else {
            let Some(component) = size.solid_mean_diameter_mm.filter(|d| d.is_finite()) else {
                return Proposal::Missing(Missing::SolidComponent);
            };
            let category = if below(component, PART_SOLID_COMPONENT_CAT4A_MM) {
                Category::C3
            } else if below(component, PART_SOLID_COMPONENT_CAT4B_MM) {
                Category::C4A
            } else {
                Category::C4B
            };
            (
                category,
                Reason::PartSolid {
                    total_mm: total,
                    solid_mm: Some(component),
                },
            )
        }
    } else if solid {
        // Step 5.
        if r.yes(&config.airway_segmental) {
            (Category::C4A, Reason::AirwaySegmental)
        } else if r.yes(&config.airway_subsegmental) {
            (Category::C2, Reason::AirwaySubsegmental)
        } else {
            let Some(size) = size else {
                return Proposal::Missing(Missing::Size);
            };
            let mean = size.mean_diameter_mm;
            // A spiculated nodule is not the smooth perifissural one the
            // juxtapleural rule describes: the size rules then apply (4X).
            if below(mean, JUXTAPLEURAL_CAT2_BELOW_MM)
                && r.yes(&config.juxtapleural)
                && !r.yes(&config.spiculation)
            {
                (Category::C2, Reason::Juxtapleural { mean_mm: mean })
            } else {
                let category = if below(mean, SOLID_CAT3_MM) {
                    Category::C2
                } else if below(mean, SOLID_CAT4A_MM) {
                    Category::C3
                } else if below(mean, SOLID_CAT4B_MM) {
                    Category::C4A
                } else {
                    Category::C4B
                };
                (category, Reason::Solid { mean_mm: mean })
            }
        }
    } else {
        // Step 6.
        let Some(size) = size else {
            return Proposal::Missing(Missing::Size);
        };
        let mean = size.mean_diameter_mm;
        let category = if below(mean, NON_SOLID_CAT3_MM) {
            Category::C2
        } else {
            Category::C3
        };
        (category, Reason::NonSolid { mean_mm: mean })
    };
    // Step 7.
    let spiculated = matches!(category, Category::C3 | Category::C4A | Category::C4B)
        && r.yes(&config.spiculation);
    let category = if spiculated { Category::C4X } else { category };
    proposal(category, reason, spiculated, r.shown_assumed_no())
}

/// Step 2: an atypical cyst needs its three answers, unless those given
/// already decide (with opacity; thick-walled or multilocular).
fn assess_cyst(r: &Reader) -> Proposal {
    let config = r.config;
    match r.answer(&config.cyst_opacity) {
        None => return Proposal::Missing(Missing::Answer(config.cyst_opacity.clone())),
        Some(true) => return Proposal::ReaderDecides,
        Some(false) => {}
    }
    let thick = r.answer(&config.thick_walled_cyst);
    let multilocular = r.answer(&config.multilocular_cyst);
    let reason = if thick == Some(true) {
        Reason::ThickWalledCyst
    } else if multilocular == Some(true) {
        Reason::MultilocularCyst
    } else if thick.is_none() {
        return Proposal::Missing(Missing::Answer(config.thick_walled_cyst.clone()));
    } else if multilocular.is_none() {
        return Proposal::Missing(Missing::Answer(config.multilocular_cyst.clone()));
    } else {
        return Proposal::Unclassified;
    };
    proposal(Category::C4A, reason, false, Vec::new())
}

/// Item of a segment's measurement group holding its Lung-RADS category.
pub fn category_item(config: &LungRadsConfig, category: Category) -> ContentItem {
    ContentItem::new(
        Relationship::Contains,
        config.category_concept.clone(),
        ContentValue::Code(category.code()),
    )
}

/// The category written by [`category_item`] in a measurement group.
pub fn category_from_group(config: &LungRadsConfig, group: &ContentItem) -> Option<Category> {
    group
        .children
        .iter()
        .find(|c| {
            c.concept
                .as_ref()
                .is_some_and(|k| stored_as(k, &config.category_concept))
        })
        .and_then(ContentItem::code)
        .and_then(Category::from_code)
}

/// Concept of the item saying that a segment's category is the reader's
/// own choice, not the grid's proposal.
fn chosen_concept() -> Code {
    Code::new(
        "LRCHOSEN",
        SCHEME,
        "Lung-RADS category chosen by the reader",
    )
}

/// SNOMED CT « Yes », the value of [`chosen_item`].
fn yes_code() -> Code {
    Code::new("373066001", "SCT", "Yes")
}

/// Item of a segment's measurement group saying that its category item was
/// chosen by the reader (`99OXIDEVIEWER LRCHOSEN` = SCT « Yes »): written
/// beside [`category_item`] only then, so that reading the report back
/// tells a reader's choice from a proposal written down.
pub fn chosen_item() -> ContentItem {
    ContentItem::new(
        Relationship::Contains,
        chosen_concept(),
        ContentValue::Code(yes_code()),
    )
}

/// Whether a measurement group holds [`chosen_item`]. A report without it
/// (older ones too) holds a proposal.
pub fn chosen_in_group(group: &ContentItem) -> bool {
    let concept = chosen_concept();
    let yes = yes_code();
    group.children.iter().any(|c| {
        c.concept.as_ref().is_some_and(|k| stored_as(k, &concept))
            && c.code().is_some_and(|v| stored_as(v, &yes))
    })
}

/// Category of the exam: the highest of its segments (ACR note 1).
pub fn exam_category(categories: &[Category]) -> Option<Category> {
    categories.iter().copied().max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::questionnaire::{Answers, Questionnaire, code_key};
    use crate::seg::metrics::{SegmentMetrics, SolidMetrics, ValueStats};
    use serde_json::Value;

    const FIXTURE: &str = include_str!("../tests/data/lung_screening.json");

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("fixture JSON")
    }

    fn questionnaire() -> Questionnaire {
        Questionnaire::from_json(&fixture()["characteristicOptionsList"]).expect("questionnaire")
    }

    fn config() -> LungRadsConfig {
        LungRadsConfig::from_json(&fixture()["lungRads"], &questionnaire()).expect("lungRads")
    }

    /// The code of `choice` (a `"<scheme>-<value>"` key) in question `question`.
    fn choice(q: &Questionnaire, question: &str, choice: &str) -> crate::seg::Code {
        q.questions
            .iter()
            .find(|x| x.key() == question)
            .and_then(|x| x.choices.iter().find(|c| code_key(&c.code) == choice))
            .map(|c| c.code.clone())
            .unwrap_or_else(|| panic!("{question} / {choice}"))
    }

    /// The « no » choice of a yes/no question of the fixture.
    fn no_key(q: &Questionnaire, question: &str) -> String {
        q.questions
            .iter()
            .find(|x| x.key() == question)
            .and_then(|x| x.choices.iter().find(|c| c.code.meaning == "no"))
            .map(|c| code_key(&c.code))
            .expect("no choice")
    }

    /// Answers: the finding, then each yes/no question of the config answered
    /// « no » unless listed in `yes` or `unanswered`.
    fn answers(finding: &str, yes: &[&str], unanswered: &[&str]) -> Answers {
        let q = questionnaire();
        let c = config();
        let mut a = Answers::default();
        a.choices
            .insert(c.finding.clone(), choice(&q, &c.finding, finding));
        for key in c.yes_no_questions() {
            if unanswered.contains(&key) {
                continue;
            }
            let answer = if yes.contains(&key) {
                c.yes.clone()
            } else {
                no_key(&q, key)
            };
            a.choices.insert(key.to_owned(), choice(&q, key, &answer));
        }
        a
    }

    fn size(mean: f64, solid: Option<f64>) -> NoduleSize {
        NoduleSize {
            mean_diameter_mm: mean,
            solid_mean_diameter_mm: solid,
        }
    }

    fn category(p: &Proposal) -> Option<Category> {
        match p {
            Proposal::Category { category, .. } => Some(*category),
            _ => None,
        }
    }

    fn reason(p: &Proposal) -> Reason {
        match p {
            Proposal::Category { basis, .. } => basis.reason.clone(),
            other => panic!("no category: {other:?}"),
        }
    }

    #[test]
    fn unanswered_finding_is_missing() {
        let c = config();
        assert_eq!(
            assess(&c, &Answers::default(), Some(&size(5.0, None))),
            Proposal::Missing(Missing::Finding)
        );
    }

    #[test]
    fn benign_calcification_or_fat_is_one() {
        let c = config();
        let big = size(20.0, None);
        let p = assess(
            &c,
            &answers(&c.solid, &[&c.benign_calcification], &[]),
            Some(&big),
        );
        assert_eq!(category(&p), Some(Category::C1));
        assert_eq!(reason(&p), Reason::BenignCalcification);
        let p = assess(&c, &answers(&c.solid, &[&c.fat], &[]), Some(&big));
        assert_eq!(category(&p), Some(Category::C1));
        assert_eq!(reason(&p), Reason::Fat);
        // A benign feature needs no size.
        let p = assess(&c, &answers(&c.solid, &[&c.fat], &[]), None);
        assert_eq!(category(&p), Some(Category::C1));
        // Step 3 holds for a non-solid nodule too.
        let p = assess(
            &c,
            &answers(&c.non_solid, &[&c.benign_calcification], &[]),
            Some(&big),
        );
        assert_eq!(category(&p), Some(Category::C1));
    }

    #[test]
    fn solid_thresholds() {
        let c = config();
        let a = answers(&c.solid, &[], &[]);
        for (mm, expected) in [
            (5.9, Category::C2),
            (6.0, Category::C3),
            (7.9, Category::C3),
            (8.0, Category::C4A),
            (14.9, Category::C4A),
            (15.0, Category::C4B),
        ] {
            let p = assess(&c, &a, Some(&size(mm, None)));
            assert_eq!(category(&p), Some(expected), "{mm} mm");
            assert_eq!(reason(&p), Reason::Solid { mean_mm: mm });
        }
        // The grid compares the mean diameter reported to 0.1 mm (ACR note 4).
        let p = assess(&c, &a, Some(&size(5.96, None)));
        assert_eq!(category(&p), Some(Category::C3));
    }

    #[test]
    fn juxtapleural_under_ten_is_two() {
        let c = config();
        let a = answers(&c.solid, &[&c.juxtapleural], &[]);
        let p = assess(&c, &a, Some(&size(9.9, None)));
        assert_eq!(category(&p), Some(Category::C2));
        assert_eq!(reason(&p), Reason::Juxtapleural { mean_mm: 9.9 });
        let p = assess(&c, &a, Some(&size(10.0, None)));
        assert_eq!(category(&p), Some(Category::C4A));
        assert_eq!(reason(&p), Reason::Solid { mean_mm: 10.0 });
    }

    #[test]
    fn spiculation_cancels_the_juxtapleural_rule() {
        let c = config();
        let a = answers(&c.solid, &[&c.juxtapleural, &c.spiculation], &[]);
        let p = assess(&c, &a, Some(&size(9.0, None)));
        assert_eq!(category(&p), Some(Category::C4X));
        assert_eq!(reason(&p), Reason::Solid { mean_mm: 9.0 });
        let p = assess(&c, &a, Some(&size(7.0, None)));
        assert_eq!(category(&p), Some(Category::C4X));
        // Below 6 mm the size rule gives 2, which spiculation does not raise.
        let p = assess(&c, &a, Some(&size(5.0, None)));
        assert_eq!(category(&p), Some(Category::C2));
        assert_eq!(reason(&p), Reason::Solid { mean_mm: 5.0 });
        // Spiculation unanswered: counted as « no », the juxtapleural rule holds.
        let a = answers(&c.solid, &[&c.juxtapleural], &[&c.spiculation]);
        let p = assess(&c, &a, Some(&size(9.0, None)));
        assert_eq!(category(&p), Some(Category::C2));
        let Proposal::Category { basis, .. } = &p else {
            unreachable!()
        };
        assert!(basis.assumed_no.contains(&c.spiculation), "{basis:?}");
    }

    #[test]
    fn airway_nodules() {
        let c = config();
        let p = assess(
            &c,
            &answers(&c.solid, &[&c.airway_segmental], &[]),
            Some(&size(3.0, None)),
        );
        assert_eq!(category(&p), Some(Category::C4A));
        assert_eq!(reason(&p), Reason::AirwaySegmental);
        let p = assess(
            &c,
            &answers(&c.solid, &[&c.airway_subsegmental], &[]),
            Some(&size(12.0, None)),
        );
        assert_eq!(category(&p), Some(Category::C2));
        assert_eq!(reason(&p), Reason::AirwaySubsegmental);
    }

    #[test]
    fn part_solid_thresholds() {
        let c = config();
        let a = answers(&c.solid, &[&c.part_solid], &[]);
        let p = assess(&c, &a, Some(&size(5.9, None)));
        assert_eq!(category(&p), Some(Category::C2));
        assert_eq!(
            reason(&p),
            Reason::PartSolid {
                total_mm: 5.9,
                solid_mm: None
            }
        );
        for (total, solid, expected) in [
            (6.0, 5.9, Category::C3),
            (6.0, 6.0, Category::C4A),
            (10.0, 7.9, Category::C4A),
            (10.0, 8.0, Category::C4B),
        ] {
            let p = assess(&c, &a, Some(&size(total, Some(solid))));
            assert_eq!(category(&p), Some(expected), "{total} / {solid}");
            assert_eq!(
                reason(&p),
                Reason::PartSolid {
                    total_mm: total,
                    solid_mm: Some(solid)
                }
            );
        }
        assert_eq!(
            assess(&c, &a, Some(&size(6.0, None))),
            Proposal::Missing(Missing::SolidComponent)
        );
        // « Partially solid » is asked of non-solid nodules too.
        let a = answers(&c.non_solid, &[&c.part_solid], &[]);
        let p = assess(&c, &a, Some(&size(12.0, Some(6.5))));
        assert_eq!(category(&p), Some(Category::C4A));
    }

    #[test]
    fn non_solid_thresholds() {
        let c = config();
        let a = answers(&c.non_solid, &[], &[]);
        let p = assess(&c, &a, Some(&size(29.9, None)));
        assert_eq!(category(&p), Some(Category::C2));
        assert_eq!(reason(&p), Reason::NonSolid { mean_mm: 29.9 });
        let p = assess(&c, &a, Some(&size(30.0, None)));
        assert_eq!(category(&p), Some(Category::C3));
        assert_eq!(assess(&c, &a, None), Proposal::Missing(Missing::Size));
    }

    #[test]
    fn cysts() {
        let c = config();
        let s = size(20.0, None);
        let p = assess(&c, &answers(&c.cyst, &[&c.cyst_opacity], &[]), Some(&s));
        assert_eq!(p, Proposal::ReaderDecides);
        let p = assess(
            &c,
            &answers(&c.cyst, &[&c.thick_walled_cyst], &[]),
            Some(&s),
        );
        assert_eq!(category(&p), Some(Category::C4A));
        assert_eq!(reason(&p), Reason::ThickWalledCyst);
        let p = assess(
            &c,
            &answers(&c.cyst, &[&c.multilocular_cyst], &[]),
            Some(&s),
        );
        assert_eq!(category(&p), Some(Category::C4A));
        assert_eq!(reason(&p), Reason::MultilocularCyst);
        // A cyst needs no size.
        let p = assess(&c, &answers(&c.cyst, &[&c.multilocular_cyst], &[]), None);
        assert_eq!(category(&p), Some(Category::C4A));
        assert_eq!(
            assess(&c, &answers(&c.cyst, &[], &[]), Some(&s)),
            Proposal::Unclassified
        );
        assert_eq!(
            assess(
                &c,
                &answers(&c.cyst, &[], &[&c.multilocular_cyst]),
                Some(&s)
            ),
            Proposal::Missing(Missing::Answer(c.multilocular_cyst.clone()))
        );
        assert_eq!(
            assess(&c, &answers(&c.cyst, &[], &[&c.cyst_opacity]), Some(&s)),
            Proposal::Missing(Missing::Answer(c.cyst_opacity.clone()))
        );
        // An answer that cannot change the result is not required.
        let p = assess(
            &c,
            &answers(&c.cyst, &[&c.multilocular_cyst], &[&c.thick_walled_cyst]),
            Some(&s),
        );
        assert_eq!(category(&p), Some(Category::C4A));
        assert_eq!(
            assess(
                &c,
                &answers(&c.cyst, &[], &[&c.thick_walled_cyst]),
                Some(&s)
            ),
            Proposal::Missing(Missing::Answer(c.thick_walled_cyst.clone()))
        );
    }

    #[test]
    fn spiculation_makes_three_and_four_into_4x() {
        let c = config();
        let a = answers(&c.solid, &[&c.spiculation], &[]);
        let p = assess(&c, &a, Some(&size(7.0, None)));
        assert_eq!(category(&p), Some(Category::C4X));
        let Proposal::Category { basis, .. } = &p else {
            unreachable!()
        };
        assert!(basis.spiculated);
        assert_eq!(basis.reason, Reason::Solid { mean_mm: 7.0 });
        let p = assess(&c, &a, Some(&size(20.0, None)));
        assert_eq!(category(&p), Some(Category::C4X));
        let p = assess(&c, &a, Some(&size(5.0, None)));
        assert_eq!(category(&p), Some(Category::C2));
        let Proposal::Category { basis, .. } = &p else {
            unreachable!()
        };
        assert!(!basis.spiculated);
        // Not spiculated: unchanged.
        let p = assess(&c, &answers(&c.solid, &[], &[]), Some(&size(20.0, None)));
        assert_eq!(category(&p), Some(Category::C4B));
    }

    #[test]
    fn unanswered_yes_no_counts_as_no_and_says_so() {
        let c = config();
        let a = answers(&c.solid, &[], &[&c.benign_calcification]);
        let p = assess(&c, &a, Some(&size(7.0, None)));
        assert_eq!(category(&p), Some(Category::C3));
        let Proposal::Category { basis, .. } = &p else {
            unreachable!()
        };
        assert_eq!(basis.assumed_no, vec![c.benign_calcification.clone()]);
        // Every answer given: nothing assumed.
        let p = assess(&c, &answers(&c.solid, &[], &[]), Some(&size(7.0, None)));
        let Proposal::Category { basis, .. } = &p else {
            unreachable!()
        };
        assert!(basis.assumed_no.is_empty());
    }

    fn metrics(in_pixels: bool, values: bool, solid: Option<f64>) -> SegmentMetrics {
        SegmentMetrics {
            voxels: 100,
            volume_mm3: 100.0,
            long_axis_mm: 8.0,
            short_axis_mm: 6.0,
            mean_diameter_mm: 7.0,
            axis_slice: 0,
            components_on_axis_slice: 1,
            values: values.then_some(ValueStats {
                mean: -100.0,
                std_dev: 50.0,
                min: -500.0,
                max: 100.0,
            }),
            solid: solid.map(|d| SolidMetrics {
                volume_mm3: 10.0,
                mean_diameter_mm: d,
            }),
            in_pixels,
        }
    }

    #[test]
    fn pixels_only_sizes_propose_nothing() {
        assert_eq!(size_of(&metrics(true, true, Some(3.0))), None);
        let c = config();
        assert_eq!(
            assess(&c, &answers(&c.solid, &[], &[]), None),
            Proposal::Missing(Missing::Size)
        );
    }

    #[test]
    fn size_of_keeps_the_solid_component_only_once_values_are_known() {
        assert_eq!(
            size_of(&metrics(false, true, Some(3.0))),
            Some(size(7.0, Some(3.0)))
        );
        assert_eq!(size_of(&metrics(false, true, None)), Some(size(7.0, None)));
        // Values pending: the solid component may be partial.
        assert_eq!(
            size_of(&metrics(false, false, Some(3.0))),
            Some(size(7.0, None))
        );
    }

    #[test]
    fn config_with_an_unknown_key_is_refused() {
        let q = questionnaire();
        let mut lr = fixture()["lungRads"].clone();
        lr["fat"] = "XX-1".into();
        let err = LungRadsConfig::from_json(&lr, &q).unwrap_err();
        assert!(err.contains("fat"), "{err}");
        // A choice that is not an answer of the finding question.
        let mut lr = fixture()["lungRads"].clone();
        lr["solid"] = lr["yes"].clone();
        let err = LungRadsConfig::from_json(&lr, &q).unwrap_err();
        assert!(err.contains("solid"), "{err}");
        // « yes » missing from a yes/no question.
        let mut lr = fixture()["lungRads"].clone();
        lr["yes"] = lr["solid"].clone();
        let err = LungRadsConfig::from_json(&lr, &q).unwrap_err();
        assert!(err.contains("yes"), "{err}");
        // A key left out.
        let mut lr = fixture()["lungRads"].clone();
        lr.as_object_mut().expect("object").remove("spiculation");
        let err = LungRadsConfig::from_json(&lr, &q).unwrap_err();
        assert!(err.contains("spiculation"), "{err}");
        assert!(LungRadsConfig::from_json(&Value::Null, &q).is_err());
    }

    #[test]
    fn category_concept_defaults_and_can_be_replaced() {
        let c = config();
        assert_eq!(c.category_concept.value, "LUNGRADS");
        assert_eq!(c.category_concept.scheme, "99OXIDEVIEWER");
        assert_eq!(
            c.category_concept.meaning,
            "Lung-RADS v2022 assessment category"
        );
        let q = questionnaire();
        let mut lr = fixture()["lungRads"].clone();
        lr["categoryConcept"] = serde_json::json!({
            "value": "LR", "schemeDesignator": "99SITE", "meaning": "Lung-RADS"
        });
        let c = LungRadsConfig::from_json(&lr, &q).expect("config");
        assert_eq!(c.category_concept.value, "LR");
        assert_eq!(c.category_concept.scheme, "99SITE");
        lr["categoryConcept"] = serde_json::json!({"value": "LR"});
        let err = LungRadsConfig::from_json(&lr, &q).unwrap_err();
        assert!(err.contains("categoryConcept"), "{err}");
    }

    #[test]
    fn exam_category_is_the_highest() {
        assert_eq!(
            exam_category(&[Category::C2, Category::C4A, Category::C3]),
            Some(Category::C4A)
        );
        assert_eq!(
            exam_category(&[Category::C4B, Category::C4X]),
            Some(Category::C4X)
        );
        assert_eq!(exam_category(&[]), None);
    }

    #[test]
    fn category_codes_roundtrip() {
        let labels: Vec<&str> = Category::ALL.iter().map(|c| c.label()).collect();
        assert_eq!(labels, ["0", "1", "2", "3", "4A", "4B", "4X"]);
        for c in Category::ALL {
            let code = c.code();
            assert_eq!(Category::from_code(&code), Some(c));
            assert!(code.value.len() <= 16 && code.scheme.len() <= 16);
            assert_eq!(code.meaning, format!("Lung-RADS {}", c.label()));
        }
        assert_eq!(Category::C4A.code().value, "LR4A");
        assert_eq!(Category::C4A.code().scheme, "99OXIDEVIEWER");
        let mut other = Category::C3.code();
        other.scheme = "99OTHER".into();
        assert_eq!(Category::from_code(&other), None);
    }

    #[test]
    fn assumed_no_skips_questions_the_questionnaire_hides() {
        let q = questionnaire();
        let c = config();
        // A non-solid nodule: calcification, fat and spiculation are hidden.
        let a = q.normalize(&answers(&c.non_solid, &[], &[]));
        let p = assess(&c, &a, Some(&size(12.0, None)));
        assert_eq!(category(&p), Some(Category::C2));
        let Proposal::Category { basis, .. } = &p else {
            unreachable!()
        };
        assert!(
            !basis.assumed_no.contains(&c.benign_calcification)
                && !basis.assumed_no.contains(&c.fat)
                && !basis.assumed_no.contains(&c.spiculation),
            "{:?}",
            basis.assumed_no
        );
        // A solid one shows them: a missing answer is still listed.
        let mut a = answers(&c.solid, &[], &[&c.fat]);
        a.choices.remove(&c.fat);
        let p = assess(&c, &q.normalize(&a), Some(&size(7.0, None)));
        assert_eq!(category(&p), Some(Category::C3));
    }

    #[test]
    fn config_refuses_duplicate_roles() {
        let q = questionnaire();
        let mut lr = fixture()["lungRads"].clone();
        lr["nonSolid"] = lr["solid"].clone();
        let err = LungRadsConfig::from_json(&lr, &q).unwrap_err();
        assert!(err.contains("nonSolid") || err.contains("solid"), "{err}");
        assert!(err.contains("RadLex-RID50151"), "{err}");
        let mut lr = fixture()["lungRads"].clone();
        lr["fat"] = lr["benignCalcification"].clone();
        let err = LungRadsConfig::from_json(&lr, &q).unwrap_err();
        assert!(err.contains("ParadimLungScreening2025-101"), "{err}");
    }

    #[test]
    fn empty_concept_meaning_falls_back_to_the_default() {
        let q = questionnaire();
        let mut lr = fixture()["lungRads"].clone();
        lr["categoryConcept"] = serde_json::json!({
            "value": "LR", "schemeDesignator": "99SITE", "meaning": ""
        });
        let c = LungRadsConfig::from_json(&lr, &q).expect("config");
        assert_eq!(
            c.category_concept.meaning,
            "Lung-RADS v2022 assessment category"
        );
        lr["categoryConcept"] = serde_json::json!({"value": "LR", "schemeDesignator": "99SITE"});
        let c = LungRadsConfig::from_json(&lr, &q).expect("config");
        assert!(!c.category_concept.meaning.is_empty());
    }

    #[test]
    fn the_readers_flag_roundtrips_through_its_group() {
        use crate::sr::{ContentItem, Relationship, codes};
        let c = config();
        let group = |children| {
            ContentItem::container(Relationship::Contains, codes::measurement_group(), children)
        };
        let flagged = group(vec![category_item(&c, Category::C3), chosen_item()]);
        assert!(chosen_in_group(&flagged));
        assert_eq!(category_from_group(&c, &flagged), Some(Category::C3));
        let item = chosen_item();
        let concept = item.concept.as_ref().expect("concept");
        assert_eq!(
            (concept.value.as_str(), concept.scheme.as_str()),
            ("LRCHOSEN", "99OXIDEVIEWER")
        );
        assert_eq!(concept.meaning, "Lung-RADS category chosen by the reader");
        assert!(!chosen_in_group(&group(vec![category_item(
            &c,
            Category::C3
        )])));
        // A flag whose value is not « yes » says nothing.
        let mut no = chosen_item();
        no.value = ContentValue::Code(Code::new("373067005", "SCT", "No"));
        assert!(!chosen_in_group(&group(vec![no])));
    }

    #[test]
    fn category_item_roundtrips_through_its_group() {
        use crate::sr::{ContentItem, Relationship, codes};
        let c = config();
        for cat in Category::ALL {
            let item = category_item(&c, cat);
            assert!(item.is(&c.category_concept));
            let group = ContentItem::container(
                Relationship::Contains,
                codes::measurement_group(),
                vec![item],
            );
            assert_eq!(category_from_group(&c, &group), Some(cat));
        }
        let empty = ContentItem::container(
            Relationship::Contains,
            codes::measurement_group(),
            Vec::new(),
        );
        assert_eq!(category_from_group(&c, &empty), None);
    }
}
