//! Segmentation workflows: free segmentation, or the questionnaire answered
//! for each segment, from `config.json` or imported by the user (kept in
//! this browser's `localStorage`).

use std::sync::Arc;

use oxideviewer_core::lung_rads::LungRadsConfig;
use oxideviewer_core::questionnaire::Questionnaire;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Identifier of the workflow without questionnaire.
pub const FREE_ID: &str = "free";
/// Name of the `characteristicOptionsList` at the root of `config.json`.
pub const DEFAULT_NAME: &str = "Questionnaire";
#[cfg(target_arch = "wasm32")]
const STORAGE_KEY: &str = "oxideviewer.segmentationWorkflows";

/// `segmentationWorkflows` entry of `config.json`, also the stored form of
/// an imported workflow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowConfig {
    pub name: String,
    pub characteristic_options_list: Value,
    /// Modalities the workflow is for (e.g. `["CT", "MR"]`, `["SM"]` for
    /// slides); without it, every series but slides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modalities: Option<Vec<String>>,
    /// Text shown under the workflow's name instead of the default summary
    /// (« n question(s) par segment… »), whatever the interface language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Which questions and answers of the questionnaire play each role of
    /// the Lung-RADS grid (`core::lung_rads::LungRadsConfig`); without it,
    /// nothing of Lung-RADS is shown. Kept as written, even refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lung_rads: Option<Value>,
}

/// A way to segment: segments named freely, or characterised by a
/// questionnaire.
#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    /// `free`, `config:<n>` or `imported:<name>`.
    pub id: String,
    pub name: String,
    pub questionnaire: Option<Arc<Questionnaire>>,
    /// Source list of an imported workflow, kept to store it again.
    pub imported: Option<Value>,
    /// See `WorkflowConfig::modalities`.
    pub modalities: Option<Vec<String>>,
    /// See `WorkflowConfig::description`; never blank.
    pub description: Option<String>,
    /// The Lung-RADS roles, when the workflow declares them and they fit
    /// its questionnaire.
    pub lung_rads: Option<Arc<LungRadsConfig>>,
    /// Source `lungRads` of the workflow, kept to store it again.
    pub lung_rads_source: Option<Value>,
    /// Why the declared `lungRads` was refused: the workflow goes on
    /// without Lung-RADS.
    pub lung_rads_warning: Option<String>,
}

/// `description` of a workflow, `None` when absent or blank.
fn description_of(description: Option<&str>) -> Option<String> {
    description
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
}

impl Workflow {
    pub fn free() -> Workflow {
        Workflow {
            id: FREE_ID.into(),
            name: String::new(),
            questionnaire: None,
            imported: None,
            modalities: None,
            description: None,
            lung_rads: None,
            lung_rads_source: None,
            lung_rads_warning: None,
        }
    }

    /// Whether the workflow is offered for a series of `modality`, a slide
    /// (`slide`) or not: free segmentation everywhere, a workflow without
    /// modalities for non-slides only (as before modalities existed),
    /// otherwise when its modalities list the series' one (`SM` for
    /// slides). An unknown (empty) modality accepts any non-slide workflow.
    pub fn applies_to(&self, slide: bool, modality: &str) -> bool {
        if self.is_free() {
            return true;
        }
        let Some(list) = &self.modalities else {
            return !slide;
        };
        let is = |m: &String, wanted: &str| m.trim().eq_ignore_ascii_case(wanted);
        let modality = modality.trim();
        if slide {
            list.iter().any(|m| is(m, "SM"))
        } else if modality.is_empty() {
            list.iter().any(|m| !is(m, "SM"))
        } else {
            !modality.eq_ignore_ascii_case("SM") && list.iter().any(|m| is(m, modality))
        }
    }

    pub fn is_free(&self) -> bool {
        self.id == FREE_ID
    }

    pub fn is_imported(&self) -> bool {
        self.imported.is_some()
    }

    /// The workflow of `config`, refused when its questionnaire is
    /// invalid; a refused `lungRads` only leaves Lung-RADS out
    /// (`lung_rads_warning`).
    fn checked(id: String, config: &WorkflowConfig) -> Result<Workflow, String> {
        let questionnaire = Questionnaire::from_json(&config.characteristic_options_list)?;
        let (lung_rads, lung_rads_warning) = match &config.lung_rads {
            None => (None, None),
            Some(value) => match LungRadsConfig::from_json(value, &questionnaire) {
                Ok(c) => (Some(Arc::new(c)), None),
                Err(e) => (None, Some(e)),
            },
        };
        Ok(Workflow {
            id,
            name: config.name.clone(),
            questionnaire: Some(Arc::new(questionnaire)),
            imported: None,
            modalities: config.modalities.clone(),
            description: description_of(config.description.as_deref()),
            lung_rads,
            lung_rads_source: config.lung_rads.clone(),
            lung_rads_warning,
        })
    }

    fn imported(config: &WorkflowConfig) -> Result<Workflow, String> {
        let mut workflow = Workflow::checked(format!("imported:{}", config.name), config)?;
        workflow.imported = Some(config.characteristic_options_list.clone());
        Ok(workflow)
    }

    /// The configuration this workflow was read from.
    fn config(&self) -> Option<WorkflowConfig> {
        Some(WorkflowConfig {
            name: self.name.clone(),
            characteristic_options_list: self.imported.clone()?,
            modalities: self.modalities.clone(),
            description: self.description.clone(),
            lung_rads: self.lung_rads_source.clone(),
        })
    }
}

/// A `characteristicOptionsList` alone, as a workflow configuration.
fn bare(name: &str, list: Value) -> WorkflowConfig {
    WorkflowConfig {
        name: name.to_owned(),
        characteristic_options_list: list,
        modalities: None,
        description: None,
        lung_rads: None,
    }
}

/// Workflows of `list` offered for a series of `modality`, a slide or not
/// (see `Workflow::applies_to`).
pub fn offered(list: &[Workflow], slide: bool, modality: &str) -> Vec<Workflow> {
    list.iter()
        .filter(|w| w.applies_to(slide, modality))
        .cloned()
        .collect()
}

/// First workflow of `list` offered for a series of `modality`, a slide or
/// not: the one followed by default.
pub fn first_offered(list: &[Workflow], slide: bool, modality: &str) -> Option<Workflow> {
    list.iter().find(|w| w.applies_to(slide, modality)).cloned()
}

/// Workflow chosen at first for a series of `modality`, a slide or not,
/// among those of `list` offered for it: `followed` when it is one of them,
/// else the first (« Affiner… », BF-30).
pub fn default_choice(
    list: &[Workflow],
    followed: Option<&Workflow>,
    slide: bool,
    modality: &str,
) -> Option<Workflow> {
    followed
        .filter(|w| w.applies_to(slide, modality) && list.iter().any(|l| l.id == w.id))
        .cloned()
        .or_else(|| first_offered(list, slide, modality))
}

/// Workflows of `config.json`: the root `characteristicOptionsList` first,
/// then `segmentationWorkflows`. Invalid ones are left out, with the reason.
pub fn configured(
    root_list: Option<&Value>,
    workflows: &[WorkflowConfig],
) -> (Vec<Workflow>, Vec<String>) {
    let mut list = Vec::new();
    let mut errors = Vec::new();
    if let Some(root) = root_list {
        match Workflow::checked("config:0".into(), &bare(DEFAULT_NAME, root.clone())) {
            Ok(w) => list.push(w),
            Err(e) => errors.push(format!("Questionnaire ignoré : {e}")),
        }
    }
    for (i, w) in workflows.iter().enumerate() {
        let id = format!("config:{}", i + 1);
        match Workflow::checked(id, w) {
            Ok(workflow) => {
                if let Some(e) = &workflow.lung_rads_warning {
                    errors.push(format!("Lung-RADS du workflow « {} » ignoré : {e}", w.name));
                }
                list.push(workflow);
            }
            Err(e) => errors.push(format!("Workflow « {} » ignoré : {e}", w.name)),
        }
    }
    (list, errors)
}

/// Workflows of an imported JSON file: a bare `characteristicOptionsList`
/// (named after the file), an object with `characteristicOptionsList` and
/// optional `name`, `modalities` and `description`, and/or
/// `segmentationWorkflows` (a whole `config.json` works). The file is
/// refused if one of them is invalid.
pub fn parse_import(file_name: &str, text: &str) -> Result<Vec<Workflow>, String> {
    let json: Value =
        serde_json::from_str(text).map_err(|e| format!("fichier JSON invalide : {e}"))?;
    let stem = file_name
        .rsplit_once('.')
        .map_or(file_name, |(stem, _)| stem)
        .trim();
    let stem = if stem.is_empty() { DEFAULT_NAME } else { stem };
    let mut found: Vec<WorkflowConfig> = Vec::new();
    if json.is_array() {
        found.push(bare(stem, json));
    } else {
        if let Some(list) = json.get("characteristicOptionsList") {
            let name = json
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .unwrap_or(stem);
            found.push(WorkflowConfig {
                name: name.to_owned(),
                characteristic_options_list: list.clone(),
                modalities: json
                    .get("modalities")
                    .and_then(|m| serde_json::from_value::<Vec<String>>(m.clone()).ok()),
                description: json
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                lung_rads: json.get("lungRads").cloned(),
            });
        }
        if let Some(entries) = json.get("segmentationWorkflows") {
            let entries: Vec<WorkflowConfig> = serde_json::from_value(entries.clone())
                .map_err(|e| format!("segmentationWorkflows invalide : {e}"))?;
            found.extend(entries);
        }
    }
    if found.is_empty() {
        return Err("aucun characteristicOptionsList dans le fichier".into());
    }
    found
        .iter()
        .map(|w| Workflow::imported(w).map_err(|e| format!("« {} » : {e}", w.name)))
        .collect()
}

/// Adds `new` to `list`, replacing a workflow with the same identifier, and
/// keeping the free workflow last.
pub fn merge(list: &mut Vec<Workflow>, new: Vec<Workflow>) {
    for workflow in new {
        match list.iter_mut().find(|w| w.id == workflow.id) {
            Some(slot) => *slot = workflow,
            None => {
                let at = list
                    .iter()
                    .position(Workflow::is_free)
                    .unwrap_or(list.len());
                list.insert(at, workflow);
            }
        }
    }
}

/// Every workflow offered: configured, then imported, then free.
pub fn available(configured: &[Workflow], imported: Vec<Workflow>) -> Vec<Workflow> {
    let mut list = configured.to_vec();
    list.push(Workflow::free());
    merge(&mut list, imported);
    list
}

/// Imported workflows of `list`, in their stored form.
pub fn to_stored(list: &[Workflow]) -> String {
    let stored: Vec<WorkflowConfig> = list.iter().filter_map(Workflow::config).collect();
    serde_json::to_string(&stored).unwrap_or_else(|_| "[]".into())
}

/// Imported workflows read back from their stored form; invalid entries are
/// dropped.
pub fn from_stored(text: &str) -> Vec<Workflow> {
    serde_json::from_str::<Vec<WorkflowConfig>>(text)
        .unwrap_or_default()
        .iter()
        .filter_map(|w| Workflow::imported(w).ok())
        .collect()
}

/// Imported workflows kept by this browser.
pub fn load_imported() -> Vec<Workflow> {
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

/// Keeps the imported workflows of `list` in this browser.
pub fn save_imported(list: &[Workflow]) {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = leptos::prelude::window().local_storage().ok().flatten() {
        let _ = storage.set_item(STORAGE_KEY, &to_stored(list));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = list;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn list(meaning: &str) -> Value {
        json!([{
            "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "DCM", "meaning": "Finding"},
            "isSegmentationLabel": true,
            "choices": [{"value": "1", "schemeDesignator": "L", "meaning": meaning}]
        }])
    }

    #[test]
    fn configured_workflows_keep_the_valid_ones() {
        let entries = vec![bare("Foie", list("Lésion")), bare("Vide", json!([]))];
        let (workflows, errors) = configured(Some(&list("Nodule")), &entries);
        let names: Vec<_> = workflows.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["Questionnaire", "Foie"]);
        assert_eq!(workflows[1].id, "config:1");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("Workflow « Vide » ignoré"));
        assert!(errors[0].contains("isSegmentationLabel"));
        let (none, errors) = configured(None, &[]);
        assert!(none.is_empty() && errors.is_empty());
    }

    #[test]
    fn import_accepts_a_list_an_object_or_a_config() {
        let bare = parse_import("poumon.json", &list("Nodule").to_string()).unwrap();
        assert_eq!(bare[0].name, "poumon");
        assert_eq!(bare[0].id, "imported:poumon");
        assert!(bare[0].is_imported());
        let named = json!({"name": "Sein", "characteristicOptionsList": list("Masse")});
        assert_eq!(
            parse_import("x.json", &named.to_string()).unwrap()[0].name,
            "Sein"
        );
        let config = json!({
            "dataSources": [],
            "characteristicOptionsList": list("Nodule"),
            "segmentationWorkflows": [{"name": "Foie", "characteristicOptionsList": list("Lésion")}]
        });
        let names: Vec<_> = parse_import("config.json", &config.to_string())
            .unwrap()
            .into_iter()
            .map(|w| w.name)
            .collect();
        assert_eq!(names, ["config", "Foie"]);
    }

    #[test]
    fn import_refuses_invalid_files() {
        assert!(
            parse_import("a.json", "{")
                .unwrap_err()
                .contains("JSON invalide")
        );
        assert!(
            parse_import("a.json", r#"{"name": "x"}"#)
                .unwrap_err()
                .contains("aucun characteristicOptionsList")
        );
        let error = parse_import("a.json", "[]").unwrap_err();
        assert!(error.starts_with("« a » : "), "{error}");
    }

    #[test]
    fn merge_replaces_by_id_and_keeps_free_last() {
        let configured = configured(Some(&list("Nodule")), &[]).0;
        let first = parse_import("a.json", &list("A").to_string()).unwrap();
        let mut all = available(&configured, first);
        let ids: Vec<_> = all.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["config:0", "imported:a", "free"]);
        let again = parse_import("a.json", &list("B").to_string()).unwrap();
        merge(&mut all, again);
        assert_eq!(all.len(), 3);
        assert_eq!(
            all[1].questionnaire.as_ref().unwrap().questions[0].choices[0]
                .code
                .meaning,
            "B"
        );
        assert!(all[2].is_free());
    }

    fn ids(list: &[Workflow]) -> Vec<&str> {
        list.iter().map(|w| w.id.as_str()).collect()
    }

    #[test]
    fn workflows_follow_the_modality() {
        let entries = vec![WorkflowConfig {
            name: "Pathologie".into(),
            characteristic_options_list: list("Tumeur"),
            modalities: Some(vec!["SM".into()]),
            description: None,
            lung_rads: None,
        }];
        let (configured, errors) = configured(Some(&list("Nodule")), &entries);
        assert!(errors.is_empty());
        let all = available(&configured, Vec::new());
        assert_eq!(ids(&offered(&all, true, "SM")), ["config:1", "free"]);
        assert_eq!(ids(&offered(&all, false, "CT")), ["config:0", "free"]);
        assert_eq!(ids(&offered(&all, false, "")), ["config:0", "free"]);
        let both = Workflow {
            modalities: Some(vec!["CT".into(), "sm".into()]),
            ..all[0].clone()
        };
        assert!(both.applies_to(true, "SM") && both.applies_to(false, "CT"));
        assert!(!both.applies_to(false, "MR"));
    }

    #[test]
    fn the_followed_workflow_is_chosen_when_it_applies() {
        let ct = Workflow {
            id: "config:0".into(),
            name: "Poumon".into(),
            modalities: Some(vec!["CT".into()]),
            ..Workflow::free()
        };
        let removed = Workflow {
            id: "imported:Ancien".into(),
            ..ct.clone()
        };
        let list = vec![ct.clone(), Workflow::free()];
        let id = |w: Option<Workflow>| w.map(|w| w.id);
        // None followed: the first offered, as the workflow choice does.
        assert_eq!(
            id(default_choice(&list, None, false, "CT")),
            Some(ct.id.clone())
        );
        assert_eq!(
            id(default_choice(&list, None, false, "PT")),
            Some(FREE_ID.into())
        );
        // The followed one when it is for the series and still offered.
        let free = Workflow::free();
        assert_eq!(
            id(default_choice(&list, Some(&free), false, "CT")),
            Some(FREE_ID.into())
        );
        assert_eq!(
            id(default_choice(&list, Some(&ct), false, "CT")),
            Some(ct.id.clone())
        );
        // Not for the series' modality, or gone from the list: the first offered.
        assert_eq!(
            id(default_choice(&list, Some(&ct), false, "PT")),
            Some(FREE_ID.into())
        );
        assert_eq!(
            id(default_choice(&list, Some(&removed), false, "CT")),
            Some(ct.id.clone())
        );
        assert_eq!(default_choice(&[], None, false, "CT"), None);
    }

    #[test]
    fn workflow_with_modalities_is_offered_for_those_only() {
        let lung = Workflow {
            modalities: Some(vec!["CT".into(), " mr ".into()]),
            ..Workflow::checked("config:1".into(), &bare("Poumon", list("Nodule"))).unwrap()
        };
        assert!(lung.applies_to(false, "CT"));
        assert!(lung.applies_to(false, "mr"));
        assert!(!lung.applies_to(false, "PT"));
        assert!(!lung.applies_to(false, "US"));
        assert!(!lung.applies_to(true, "SM"));
        // Modality not known yet: offered as a non-slide workflow.
        assert!(lung.applies_to(false, ""));
        // The free segmentation applies everywhere.
        assert!(Workflow::free().applies_to(false, "PT"));
        assert!(Workflow::free().applies_to(true, "SM"));
    }

    #[test]
    fn imported_workflow_keeps_its_modalities() {
        let file = json!({"name": "Patho", "characteristicOptionsList": list("Tumeur"), "modalities": ["SM"]});
        let imported = parse_import("p.json", &file.to_string()).unwrap();
        assert_eq!(imported[0].modalities, Some(vec!["SM".to_owned()]));
        let config = json!({"segmentationWorkflows": [
            {"name": "Patho", "characteristicOptionsList": list("Tumeur"), "modalities": ["SM"]}
        ]});
        assert!(parse_import("c.json", &config.to_string()).unwrap()[0].applies_to(true, "SM"));
        let back = from_stored(&to_stored(&imported));
        assert_eq!(back, imported);
        assert!(!back[0].applies_to(false, ""));
    }

    #[test]
    fn bundled_config_has_a_pathology_test_workflow() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../public/config.json")).unwrap();
        let entries: Vec<WorkflowConfig> =
            serde_json::from_value(config["segmentationWorkflows"].clone()).unwrap();
        let (workflows, errors) = configured(config.get("characteristicOptionsList"), &entries);
        assert!(errors.is_empty(), "{errors:?}");
        let pathology: Vec<&Workflow> = workflows
            .iter()
            .filter(|w| w.applies_to(true, "SM"))
            .collect();
        assert_eq!(pathology.len(), 1);
        assert!(!pathology[0].applies_to(false, ""));
        assert!(workflows.iter().any(|w| w.applies_to(false, "CT")));
    }

    /// Reads `openshift/config.json` when present (in the private repository);
    /// returns `None` in the minimal public export where `openshift/` is absent.
    fn openshift_config_json() -> Option<String> {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../openshift/config.json");
        path.exists()
            .then(|| std::fs::read_to_string(&path).unwrap())
    }

    /// « Lung Cancer Screening » is offered for CT and MR series only.
    #[test]
    fn bundled_lung_screening_is_for_ct_and_mr() {
        let mut sources = vec![include_str!("../public/config.json").to_owned()];
        if let Some(prod) = openshift_config_json() {
            sources.push(prod);
        }
        for source in sources {
            let config: Value = serde_json::from_str(&source).unwrap();
            let entries: Vec<WorkflowConfig> =
                serde_json::from_value(config["segmentationWorkflows"].clone()).unwrap();
            let (workflows, errors) = configured(None, &entries);
            assert!(errors.is_empty(), "{errors:?}");
            let lung = workflows
                .iter()
                .find(|w| w.name == "Lung Cancer Screening")
                .unwrap();
            assert!(lung.applies_to(false, "CT") && lung.applies_to(false, "MR"));
            assert!(!lung.applies_to(false, "PT") && !lung.applies_to(false, "CR"));
            assert!(!lung.applies_to(true, "SM"));
        }
    }

    /// The bundled « Lung Cancer Screening » is PARADIM's 2025 questionnaire:
    /// every `dependsOn` names an existing question and choice, and the
    /// follow-up questions depend on the finding.
    #[test]
    fn bundled_lung_screening_questionnaire_follows_the_finding() {
        use oxideviewer_core::questionnaire::{Answers, code_key};
        let config: Value = serde_json::from_str(include_str!("../public/config.json")).unwrap();
        let entries: Vec<WorkflowConfig> =
            serde_json::from_value(config["segmentationWorkflows"].clone()).unwrap();
        let (workflows, errors) = configured(None, &entries);
        assert!(errors.is_empty(), "{errors:?}");
        let lung = workflows
            .iter()
            .find(|w| w.name == "Lung Cancer Screening")
            .and_then(|w| w.questionnaire.clone())
            .unwrap();
        assert_eq!(lung.questions.len(), 14);
        for q in &lung.questions {
            for (question, answer) in &q.depends_on {
                let target = lung.questions.iter().find(|t| t.key() == *question);
                let target = target.unwrap_or_else(|| panic!("{question} inconnue"));
                assert!(
                    target.choices.iter().any(|c| code_key(&c.code) == *answer),
                    "{answer} inconnu"
                );
            }
        }
        let finding = lung.questions.iter().find(|q| q.is_label).unwrap();
        let shown = |meaning: &str| {
            let choice = finding.choices.iter().find(|c| c.code.meaning == meaning);
            let mut answers = Answers::default();
            answers
                .choices
                .insert(finding.key(), choice.unwrap().code.clone());
            assert!(choice.unwrap().color.is_some());
            lung.visible(&lung.normalize(&answers)).len()
        };
        assert_eq!(shown("solid pulmonary nodule"), 9);
        assert_eq!(shown("non-solid pulmonary nodule"), 3);
        assert_eq!(shown("atypical cyst"), 7);
    }

    #[test]
    fn a_description_replaces_the_default_summary() {
        let entries = vec![WorkflowConfig {
            name: "Foie".into(),
            characteristic_options_list: list("Lésion"),
            modalities: None,
            description: Some("  Une question par lésion hépatique. ".into()),
            lung_rads: None,
        }];
        let (configured, _) = configured(None, &entries);
        assert_eq!(
            configured[0].description.as_deref(),
            Some("Une question par lésion hépatique.")
        );
        // From config.json, an imported object, or a config's segmentationWorkflows.
        let config: crate::config::AppConfig = serde_json::from_value(json!({
            "dataSources": [],
            "segmentationWorkflows": [{
                "name": "Foie",
                "description": "Texte",
                "characteristicOptionsList": list("Lésion"),
            }]
        }))
        .unwrap();
        assert_eq!(
            config.segmentation_workflows[0].description.as_deref(),
            Some("Texte")
        );
        let object = json!({"name": "Rein", "description": "Kystes rénaux", "characteristicOptionsList": list("Kyste")});
        let imported = parse_import("r.json", &object.to_string()).unwrap();
        assert_eq!(imported[0].description.as_deref(), Some("Kystes rénaux"));
        let whole = json!({"segmentationWorkflows": [{"name": "Os", "description": "Lésions osseuses", "characteristicOptionsList": list("Lyse")}]});
        let imported = parse_import("c.json", &whole.to_string()).unwrap();
        assert_eq!(imported[0].description.as_deref(), Some("Lésions osseuses"));
        // Kept by the browser with the workflow.
        let back = from_stored(&to_stored(&imported));
        assert_eq!(back[0].description.as_deref(), Some("Lésions osseuses"));
        // Absent or blank: the default summary.
        let blank =
            json!({"name": "Vide", "description": " ", "characteristicOptionsList": list("X")});
        assert_eq!(
            parse_import("v.json", &blank.to_string()).unwrap()[0].description,
            None
        );
        assert_eq!(
            parse_import("l.json", &list("X").to_string()).unwrap()[0].description,
            None
        );
    }

    /// The `lungRads` of the bundled « Lung Cancer Screening » of the
    /// development and demo configuration is accepted against its
    /// questionnaire. The production one (`openshift/config.json`) has none:
    /// proposing a clinical category there needs a human decision.
    #[test]
    fn bundled_lung_screening_declares_lung_rads() {
        if let Some(prod) = openshift_config_json() {
            let config: Value = serde_json::from_str(&prod).unwrap();
            let entries: Vec<WorkflowConfig> =
                serde_json::from_value(config["segmentationWorkflows"].clone()).unwrap();
            let (workflows, errors) = configured(None, &entries);
            assert!(errors.is_empty(), "{errors:?}");
            assert!(workflows.iter().any(|w| w.name == "Lung Cancer Screening"));
            assert!(workflows.iter().all(|w| w.lung_rads.is_none()));
            assert!(
                entries.iter().all(|e| e.lung_rads.is_none()),
                "no lungRads in production"
            );
        }
        {
            let config: Value =
                serde_json::from_str(include_str!("../public/config.json")).unwrap();
            let entries: Vec<WorkflowConfig> =
                serde_json::from_value(config["segmentationWorkflows"].clone()).unwrap();
            let (workflows, errors) = configured(None, &entries);
            assert!(errors.is_empty(), "{errors:?}");
            let lung = workflows
                .iter()
                .find(|w| w.name == "Lung Cancer Screening")
                .unwrap();
            let lung_rads = lung.lung_rads.as_ref().expect("lungRads");
            assert_eq!(lung_rads.finding, "SCT-121071");
            assert_eq!(lung.lung_rads_warning, None);
            // The other workflows show nothing of Lung-RADS.
            assert!(
                workflows
                    .iter()
                    .filter(|w| w.name != "Lung Cancer Screening")
                    .all(|w| w.lung_rads.is_none())
            );
        }
    }

    /// The bundled workflow, as an importable object with its `lungRads`.
    fn lung_object(lung_rads: Value) -> Value {
        let config: Value = serde_json::from_str(include_str!("../public/config.json")).unwrap();
        let lung = config["segmentationWorkflows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == "Lung Cancer Screening")
            .unwrap()
            .clone();
        json!({
            "name": "Dépistage",
            "characteristicOptionsList": lung["characteristicOptionsList"],
            "lungRads": lung_rads,
        })
    }

    fn bundled_lung_rads() -> Value {
        let config: Value = serde_json::from_str(include_str!("../public/config.json")).unwrap();
        config["segmentationWorkflows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == "Lung Cancer Screening")
            .unwrap()["lungRads"]
            .clone()
    }

    #[test]
    fn imported_workflow_keeps_lung_rads() {
        let file = lung_object(bundled_lung_rads());
        let imported = parse_import("d.json", &file.to_string()).unwrap();
        assert!(imported[0].lung_rads.is_some());
        let back = from_stored(&to_stored(&imported));
        assert_eq!(back, imported);
        assert!(back[0].lung_rads.is_some());
        // In a whole config's segmentationWorkflows too.
        let config = json!({"segmentationWorkflows": [file]});
        let imported = parse_import("c.json", &config.to_string()).unwrap();
        assert!(imported[0].lung_rads.is_some());
        // Without lungRads, nothing of Lung-RADS.
        let plain = parse_import("l.json", &list("X").to_string()).unwrap();
        assert!(plain[0].lung_rads.is_none() && plain[0].lung_rads_warning.is_none());
    }

    /// A `lungRads` naming a question the questionnaire does not have leaves
    /// the workflow usable without Lung-RADS, and says so.
    #[test]
    fn refused_lung_rads_keeps_the_workflow() {
        let mut lung_rads = bundled_lung_rads();
        lung_rads["spiculation"] = json!("LOCAL-inconnue");
        let file = lung_object(lung_rads);
        let entries: Vec<WorkflowConfig> = vec![serde_json::from_value(file.clone()).unwrap()];
        let (workflows, errors) = configured(None, &entries);
        assert_eq!(workflows.len(), 1, "the workflow is kept");
        assert!(workflows[0].questionnaire.is_some());
        assert_eq!(workflows[0].lung_rads, None);
        let warning = workflows[0].lung_rads_warning.as_deref().unwrap();
        assert!(warning.contains("spiculation"), "{warning}");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("Lung-RADS") && errors[0].contains("Dépistage"));
        // Imported: kept with the warning, which is stored with it.
        let imported = parse_import("d.json", &file.to_string()).unwrap();
        assert_eq!(imported[0].lung_rads, None);
        assert!(imported[0].lung_rads_warning.is_some());
        let back = from_stored(&to_stored(&imported));
        assert_eq!(back, imported);
        // Not an object at all: the same.
        let file = lung_object(json!("oui"));
        let imported = parse_import("d.json", &file.to_string()).unwrap();
        assert!(imported[0].lung_rads.is_none() && imported[0].lung_rads_warning.is_some());
    }

    #[test]
    fn imported_workflows_roundtrip_through_storage() {
        let mut all = available(&configured(Some(&list("N")), &[]).0, Vec::new());
        merge(
            &mut all,
            parse_import("a.json", &list("A").to_string()).unwrap(),
        );
        let stored = to_stored(&all);
        let back = from_stored(&stored);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0], all[1]);
        assert!(from_stored("not json").is_empty());
    }
}
