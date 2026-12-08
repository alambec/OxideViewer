//! Questionnaire answered for each segment of a segmentation, and its DICOM
//! SR encoding: one measurement group per segment, referencing the segment
//! in the DICOM SEG (after the PARADIM `ohif-dicom-annotator` extension).
//!
//! The configuration uses the extension's format (`characteristicOptionsList`):
//!
//! ```json
//! [{
//!   "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "DCM", "meaning": "Finding"},
//!   "label": "Constat (optional text shown instead of the meaning)",
//!   "isSegmentationLabel": true,
//!   "choices": [{"value": "…", "schemeDesignator": "SCT", "meaning": "…", "rbgValues": [255, 0, 0]}],
//!   "dependsOn": [["DCM-121071", "SCT-…"]]
//! }]
//! ```

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::seg::Code;
use crate::seg::encode::single_value;
use crate::sr::{CompositeRef, ContentItem, ContentValue, ImageRef, Relationship, codes, tid1500};
use crate::uid::generate_uid;

/// One allowed answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub code: Code,
    /// Segment colour when this answers the label question.
    pub color: Option<[u8; 3]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub concept: Code,
    /// Text shown to the reader (`label` in the configuration), else the
    /// concept meaning.
    pub label: Option<String>,
    pub choices: Vec<Choice>,
    /// Its answer names and colours the segment.
    pub is_label: bool,
    /// `(question key, answer key)` pairs: shown if any matches.
    pub depends_on: Vec<(String, String)>,
}

impl Question {
    pub fn key(&self) -> String {
        code_key(&self.concept)
    }

    /// Text of the question shown to the reader.
    pub fn text(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.concept.meaning)
    }
}

/// `"<scheme>-<value>"`, the key `dependsOn` uses.
pub fn code_key(code: &Code) -> String {
    format!("{}-{}", code.scheme, code.value)
}

/// Answers given for one segment.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Answers {
    /// Chosen answer by question key.
    pub choices: BTreeMap<String, Code>,
    pub comment: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Questionnaire {
    pub questions: Vec<Question>,
}

pub(crate) fn code_from(value: &Value) -> Option<Code> {
    let field = |name: &str| value.get(name)?.as_str().map(str::to_owned);
    Some(Code {
        value: field("value")?,
        scheme: field("schemeDesignator")?,
        meaning: field("meaning").unwrap_or_default(),
    })
}

impl Questionnaire {
    /// Reads a `characteristicOptionsList` array, with the extension's
    /// checks: every question has choices, exactly one is the label.
    pub fn from_json(list: &Value) -> Result<Questionnaire, String> {
        let items = list
            .as_array()
            .ok_or("la liste des questions doit être un tableau")?;
        let mut questions = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let concept = item
                .get("ConceptNameCodeSequence")
                .and_then(code_from)
                .ok_or(format!(
                    "question {} : ConceptNameCodeSequence invalide",
                    i + 1
                ))?;
            let choices: Vec<Choice> = item
                .get("choices")
                .and_then(Value::as_array)
                .map(|c| {
                    c.iter()
                        .filter_map(|choice| {
                            let color = choice.get("rbgValues").and_then(|rgb| {
                                let v: Vec<u8> = rgb
                                    .as_array()?
                                    .iter()
                                    .filter_map(|x| x.as_u64().map(|x| x.min(255) as u8))
                                    .collect();
                                <[u8; 3]>::try_from(v).ok()
                            });
                            Some(Choice {
                                code: code_from(choice)?,
                                color,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if choices.is_empty() {
                return Err(format!("question « {} » sans choix", concept.meaning));
            }
            let depends_on = item
                .get("dependsOn")
                .and_then(Value::as_array)
                .map(|pairs| {
                    pairs
                        .iter()
                        .filter_map(|p| {
                            let p = p.as_array()?;
                            Some((
                                p.first()?.as_str()?.to_owned(),
                                p.get(1)?.as_str()?.to_owned(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            questions.push(Question {
                concept,
                label: item.get("label").and_then(Value::as_str).map(str::to_owned),
                choices,
                is_label: item
                    .get("isSegmentationLabel")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                depends_on,
            });
        }
        match questions.iter().filter(|q| q.is_label).count() {
            1 => Ok(Questionnaire { questions }),
            0 => Err("aucune question n'est marquée isSegmentationLabel".into()),
            _ => Err("plusieurs questions sont marquées isSegmentationLabel".into()),
        }
    }

    /// Indices of the questions shown for `answers`, in order. A question is
    /// shown when it depends on nothing, or one of its pairs matches the
    /// answer of a shown question.
    pub fn visible(&self, answers: &Answers) -> Vec<usize> {
        let mut shown: Vec<usize> = Vec::new();
        for (i, q) in self.questions.iter().enumerate() {
            let ok = q.depends_on.is_empty()
                || q.depends_on.iter().any(|(question, answer)| {
                    shown.iter().any(|&j| self.questions[j].key() == *question)
                        && answers
                            .choices
                            .get(question)
                            .is_some_and(|c| code_key(c) == *answer)
                });
            if ok {
                shown.push(i);
            }
        }
        shown
    }

    /// `answers` completed so every shown question has an answer (its first
    /// choice by default) and answers of hidden questions are dropped.
    pub fn normalize(&self, answers: &Answers) -> Answers {
        let mut current = answers.clone();
        // Showing a question can show others: iterate to a fixed point.
        for _ in 0..=self.questions.len() {
            let visible = self.visible(&current);
            let mut next = Answers {
                choices: BTreeMap::new(),
                comment: current.comment.clone(),
            };
            for &i in &visible {
                let q = &self.questions[i];
                let chosen = current
                    .choices
                    .get(&q.key())
                    .filter(|c| q.choices.iter().any(|choice| choice.code == **c))
                    .cloned()
                    .unwrap_or_else(|| q.choices[0].code.clone());
                next.choices.insert(q.key(), chosen);
            }
            if next == current {
                break;
            }
            current = next;
        }
        current
    }

    /// The label question and its chosen answer.
    pub fn label(&self, answers: &Answers) -> Option<(&Question, &Choice)> {
        let q = self.questions.iter().find(|q| q.is_label)?;
        let code = answers.choices.get(&q.key())?;
        Some((q, q.choices.iter().find(|c| c.code == *code)?))
    }
}

/// The SEG segment a measurement group describes.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentRef {
    /// SEG instance and DICOM segment number.
    pub seg: ImageRef,
    pub label: String,
    /// Series the segmentation was drawn on.
    pub source_series_uid: String,
}

/// One characterised segment of a report: its answers and the extra items
/// (measurements, Lung-RADS category) written in its group.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentReport {
    pub segment: SegmentRef,
    pub answers: Answers,
    pub extra: Vec<ContentItem>,
}

/// Measurement group of one characterised segment: the segment reference,
/// every shown question with its answer, the `extra` items, and the comment.
pub fn segment_group(questionnaire: &Questionnaire, report: &SegmentReport) -> ContentItem {
    let segment = &report.segment;
    let answers = questionnaire.normalize(&report.answers);
    let contains = Relationship::Contains;
    let mut children = vec![
        ContentItem::new(
            Relationship::HasObsContext,
            codes::tracking_identifier(),
            ContentValue::Text(segment.label.clone()),
        ),
        ContentItem::new(
            Relationship::HasObsContext,
            codes::tracking_uid(),
            ContentValue::UidRef(generate_uid()),
        ),
        ContentItem::new(
            contains,
            codes::referenced_segment(),
            ContentValue::Image(segment.seg.clone()),
        ),
        ContentItem::new(
            contains,
            codes::source_series(),
            ContentValue::UidRef(segment.source_series_uid.clone()),
        ),
    ];
    let mut items = answer_items(questionnaire, &answers);
    // The comment stays last, after the extra items.
    let comment = items.pop_if(|i| i.is(&codes::comment()));
    children.extend(items);
    children.extend(report.extra.iter().cloned());
    children.extend(comment);
    ContentItem::container(contains, codes::measurement_group(), children)
}

/// Items of every shown question with its answer, and the comment.
fn answer_items(questionnaire: &Questionnaire, answers: &Answers) -> Vec<ContentItem> {
    let contains = Relationship::Contains;
    let mut items: Vec<ContentItem> = questionnaire
        .visible(answers)
        .into_iter()
        .filter_map(|i| {
            let q = &questionnaire.questions[i];
            let answer = answers.choices.get(&q.key())?;
            Some(ContentItem::new(
                contains,
                q.concept.clone(),
                ContentValue::Code(answer.clone()),
            ))
        })
        .collect();
    if !answers.comment.trim().is_empty() {
        items.push(ContentItem::new(
            contains,
            codes::comment(),
            ContentValue::Text(answers.comment.trim().to_owned()),
        ));
    }
    items
}

/// Whether `stored`, read back from DICOM, is `configured` as the encoder
/// wrote it: code value and scheme are SH (16 characters), so a longer
/// configured value (`ParadimLungScreening2025`) comes back clipped.
pub(crate) fn stored_as(stored: &Code, configured: &Code) -> bool {
    let sh = |s: &str| single_value(s, 16);
    sh(&stored.value) == sh(&configured.value) && sh(&stored.scheme) == sh(&configured.scheme)
}

/// Answers to `questionnaire` found in a measurement group, as the
/// configured codes (full scheme and meaning).
fn group_answers(questionnaire: &Questionnaire, group: &ContentItem) -> Answers {
    let mut answers = Answers::default();
    for q in &questionnaire.questions {
        let item = group
            .children
            .iter()
            .find(|c| c.concept.as_ref().is_some_and(|c| stored_as(c, &q.concept)));
        if let Some(code) = item.and_then(ContentItem::code) {
            let chosen = q
                .choices
                .iter()
                .find(|choice| stored_as(code, &choice.code))
                .map_or_else(|| code.clone(), |choice| choice.code.clone());
            answers.choices.insert(q.key(), chosen);
        }
    }
    answers.comment = group
        .child(&codes::comment())
        .and_then(ContentItem::text)
        .unwrap_or_default()
        .to_owned();
    answers
}

/// A zone of a slide characterised in a questionnaire report: its
/// annotation group in an ANN instance.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneRef {
    pub ann: CompositeRef,
    /// Annotation Group UID of the zone (`Zone::uid`).
    pub group_uid: String,
    pub label: String,
    /// The slide series.
    pub source_series_uid: String,
}

/// Measurement group of one characterised zone: like `segment_group`,
/// with the ANN (COMPOSITE) and the annotation group UID (UIDREF) in place
/// of the segment.
pub fn zone_group(questionnaire: &Questionnaire, zone: &ZoneRef, answers: &Answers) -> ContentItem {
    let answers = questionnaire.normalize(answers);
    let contains = Relationship::Contains;
    let mut children = vec![
        ContentItem::new(
            Relationship::HasObsContext,
            codes::tracking_identifier(),
            ContentValue::Text(zone.label.clone()),
        ),
        ContentItem::new(
            Relationship::HasObsContext,
            codes::tracking_uid(),
            ContentValue::UidRef(generate_uid()),
        ),
        ContentItem::new(
            contains,
            codes::referenced_annotations(),
            ContentValue::Composite(zone.ann.clone()),
        ),
        ContentItem::new(
            contains,
            codes::annotation_group_uid(),
            ContentValue::UidRef(zone.group_uid.clone()),
        ),
        ContentItem::new(
            contains,
            codes::source_series(),
            ContentValue::UidRef(zone.source_series_uid.clone()),
        ),
    ];
    children.extend(answer_items(questionnaire, &answers));
    ContentItem::container(contains, codes::measurement_group(), children)
}

/// Series Description of the reports of characterised segments and zones
/// (SR written by « Terminer »), whatever the interface language.
pub const CHARACTERISTICS_SERIES_DESCRIPTION: &str = "Characteristics";

/// Measurement report of characterised zones.
pub fn zone_questionnaire_report(
    questionnaire: &Questionnaire,
    person: Option<&str>,
    zones: &[(ZoneRef, Answers)],
) -> ContentItem {
    let groups = zones
        .iter()
        .map(|(z, a)| zone_group(questionnaire, z, a))
        .collect();
    tid1500::measurement_report(person, &[], groups)
}

/// Answers of every zone group of a report: ANN SOP Instance UID,
/// annotation group UID and answers.
pub fn zone_answers_from_report(
    questionnaire: &Questionnaire,
    root: &ContentItem,
) -> Vec<(String, String, Answers)> {
    tid1500::measurement_groups(root)
        .into_iter()
        .filter_map(|group| {
            let ann = match &group.child(&codes::referenced_annotations())?.value {
                ContentValue::Composite(r) => r.sop_instance_uid.clone(),
                _ => return None,
            };
            let uid = match &group.child(&codes::annotation_group_uid())?.value {
                ContentValue::UidRef(uid) => uid.clone(),
                _ => return None,
            };
            Some((ann, uid, group_answers(questionnaire, group)))
        })
        .collect()
}

/// Measurement report of characterised segments.
pub fn questionnaire_report(
    questionnaire: &Questionnaire,
    person: Option<&str>,
    segments: &[SegmentReport],
) -> ContentItem {
    let groups = segments
        .iter()
        .map(|s| segment_group(questionnaire, s))
        .collect();
    tid1500::measurement_report(person, &[], groups)
}

/// Report saying that series `source_series_uid` was read and holds no
/// segment to characterise: no measurement group, and under Qualitative
/// Evaluations the label question (« Finding ») answered « No abnormality
/// detected » with the series read.
pub fn no_segment_report(
    questionnaire: &Questionnaire,
    person: Option<&str>,
    source_series_uid: &str,
) -> ContentItem {
    let concept = questionnaire
        .questions
        .iter()
        .find(|q| q.is_label)
        .map_or_else(codes::finding, |q| q.concept.clone());
    let contains = Relationship::Contains;
    tid1500::qualitative_report(
        person,
        vec![
            ContentItem::new(
                contains,
                concept,
                ContentValue::Code(codes::no_abnormality_detected()),
            ),
            ContentItem::new(
                contains,
                codes::source_series(),
                ContentValue::UidRef(source_series_uid.to_owned()),
            ),
        ],
    )
}

/// When `root` is a [`no_segment_report`]: the series it says holds no
/// segment (empty when the report does not name it).
pub fn no_segment_reported(root: &ContentItem) -> Option<String> {
    if !tid1500::measurement_groups(root).is_empty() {
        return None;
    }
    let evaluations = tid1500::qualitative_evaluations(root);
    let none = codes::no_abnormality_detected();
    evaluations
        .iter()
        .any(|e| e.code().is_some_and(|c| stored_as(c, &none)))
        .then(|| {
            evaluations
                .iter()
                .find(|e| {
                    e.concept
                        .as_ref()
                        .is_some_and(|c| stored_as(c, &codes::source_series()))
                })
                .and_then(|e| match &e.value {
                    ContentValue::UidRef(uid) => Some(uid.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        })
}

/// Answers of every segment group of a report: the referenced segment
/// (SEG instance and DICOM segment number) with the answers to the
/// questions of `questionnaire`.
pub fn answers_from_report(
    questionnaire: &Questionnaire,
    root: &ContentItem,
) -> Vec<(ImageRef, Answers)> {
    segment_groups(root)
        .into_iter()
        .map(|(seg, group)| (seg, group_answers(questionnaire, group)))
        .collect()
}

/// Every measurement group of a report that references a segment (SEG
/// instance and DICOM segment number), with that reference: what else a
/// group holds (`lung_rads::category_from_group`) is read from it.
pub fn segment_groups(root: &ContentItem) -> Vec<(ImageRef, &ContentItem)> {
    tid1500::measurement_groups(root)
        .into_iter()
        .filter_map(|group| {
            let reference = group
                .child(&codes::referenced_segment())
                .or_else(|| group.child(&codes::referenced_segmentation_frame()))?;
            match &reference.value {
                ContentValue::Image(r) if r.segment.is_some() => Some((r.clone(), group)),
                _ => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn lung() -> Questionnaire {
        Questionnaire::from_json(&json!([
            {
                "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "DCM", "meaning": "Finding"},
                "label": "Constat",
                "isSegmentationLabel": true,
                "choices": [
                    {"value": "N/A", "schemeDesignator": "LOCAL", "meaning": "Non renseigné", "rbgValues": [128, 128, 128]},
                    {"value": "786838002", "schemeDesignator": "SCT", "meaning": "Pulmonary nodule", "rbgValues": [255, 0, 0]},
                    {"value": "85856004", "schemeDesignator": "SCT", "meaning": "Cyst", "rbgValues": [0, 0, 255]}
                ]
            },
            {
                "ConceptNameCodeSequence": {"value": "C1", "schemeDesignator": "LOCAL", "meaning": "Composition"},
                "choices": [
                    {"value": "S", "schemeDesignator": "LOCAL", "meaning": "Solide"},
                    {"value": "PS", "schemeDesignator": "LOCAL", "meaning": "Partiellement solide"}
                ],
                "dependsOn": [["DCM-121071", "SCT-786838002"]]
            },
            {
                "ConceptNameCodeSequence": {"value": "C2", "schemeDesignator": "LOCAL", "meaning": "Part solide > 6 mm"},
                "choices": [
                    {"value": "N", "schemeDesignator": "LOCAL", "meaning": "Non"},
                    {"value": "Y", "schemeDesignator": "LOCAL", "meaning": "Oui"}
                ],
                "dependsOn": [["LOCAL-C1", "LOCAL-PS"]]
            }
        ]))
        .unwrap()
    }

    fn answer(q: &Questionnaire, i: usize, choice: usize) -> (String, Code) {
        (
            q.questions[i].key(),
            q.questions[i].choices[choice].code.clone(),
        )
    }

    #[test]
    fn segment_group_keeps_extra_items_and_answers_roundtrip() {
        use crate::lung_rads::{
            Category, LungRadsConfig, category_from_group, category_item, chosen_in_group,
            chosen_item,
        };
        use crate::seg::metrics::{SegmentMetrics, SolidMetrics, ValueStats, report_items};
        let q = Questionnaire::from_json(
            &serde_json::from_str::<serde_json::Value>(include_str!(
                "../tests/data/lung_screening.json"
            ))
            .unwrap()["characteristicOptionsList"],
        )
        .unwrap();
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../tests/data/lung_screening.json")).unwrap();
        let config = LungRadsConfig::from_json(&fixture["lungRads"], &q).unwrap();
        let mut answers = q.normalize(&Answers {
            comment: "spiculé".into(),
            ..Answers::default()
        });
        answers.comment = "spiculé".into();
        let metrics = SegmentMetrics {
            voxels: 10,
            volume_mm3: 1413.7,
            long_axis_mm: 30.0,
            short_axis_mm: 30.0,
            mean_diameter_mm: 30.0,
            axis_slice: 0,
            components_on_axis_slice: 1,
            values: Some(ValueStats {
                mean: 1000.0,
                std_dev: 5.0,
                min: 0.0,
                max: 1.0,
            }),
            solid: Some(SolidMetrics {
                volume_mm3: 10.0,
                mean_diameter_mm: 8.0,
            }),
            in_pixels: false,
        };
        let mut extra = report_items(&metrics, "CT", "HU");
        extra.push(category_item(&config, Category::C4X));
        extra.push(chosen_item());
        let segment = SegmentRef {
            seg: ImageRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
                sop_instance_uid: "9.8.7".into(),
                frames: Vec::new(),
                segment: Some(1),
                presentation: None,
            },
            label: "Nodule".into(),
            source_series_uid: "1.2.3".into(),
        };
        let report = SegmentReport {
            segment,
            answers: answers.clone(),
            extra,
        };
        let group = segment_group(&q, &report);
        // Extra items come after the answers and before the comment.
        let pos = |code: &Code| group.children.iter().position(|c| c.is(code)).unwrap();
        assert!(pos(&q.questions[0].concept) < pos(&codes::volume()));
        assert!(pos(&codes::volume()) < pos(&codes::comment()));
        let root = questionnaire_report(&q, None, &[report]);
        let source = crate::ann::tests::source();
        let encoded =
            crate::sr::encode_sr(&root, &source, &[], &crate::sr::SrOptions::default()).unwrap();
        let decoded = crate::sr::decode_sr(&encoded.part10).unwrap();
        let back = answers_from_report(&q, &decoded.root);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].1, answers);
        let groups = tid1500::measurement_groups(&decoded.root);
        assert_eq!(category_from_group(&config, groups[0]), Some(Category::C4X));
        // The reader's flag is no answer of the questionnaire.
        assert!(chosen_in_group(groups[0]));
        assert!(groups[0].child(&codes::volume()).is_some());
        // The same groups, with the segment each references.
        let by_segment = segment_groups(&decoded.root);
        assert_eq!(by_segment.len(), 1);
        assert_eq!(by_segment[0].0, back[0].0);
        assert_eq!(
            category_from_group(&config, by_segment[0].1),
            Some(Category::C4X)
        );
    }

    #[test]
    fn configuration_is_validated() {
        assert!(Questionnaire::from_json(&json!({})).is_err());
        let no_label = json!([{
            "ConceptNameCodeSequence": {"value": "1", "schemeDesignator": "L", "meaning": "Q"},
            "choices": [{"value": "a", "schemeDesignator": "L", "meaning": "A"}]
        }]);
        assert!(
            Questionnaire::from_json(&no_label)
                .unwrap_err()
                .contains("isSegmentationLabel")
        );
        let no_choice = json!([{
            "ConceptNameCodeSequence": {"value": "1", "schemeDesignator": "L", "meaning": "Q"},
            "isSegmentationLabel": true,
            "choices": []
        }]);
        assert!(
            Questionnaire::from_json(&no_choice)
                .unwrap_err()
                .contains("sans choix")
        );
        let q = lung();
        assert_eq!(q.questions[0].choices[1].color, Some([255, 0, 0]));
        assert_eq!(q.questions[0].text(), "Constat");
        assert_eq!(q.questions[1].text(), "Composition");
        assert_eq!(
            q.questions[1].depends_on,
            vec![("DCM-121071".into(), "SCT-786838002".into())]
        );
    }

    #[test]
    fn conditional_questions_follow_the_answers() {
        let q = lung();
        let defaults = q.normalize(&Answers::default());
        assert_eq!(q.visible(&defaults), vec![0]);
        assert_eq!(defaults.choices.len(), 1);
        let nodule = Answers {
            choices: [answer(&q, 0, 1)].into(),
            comment: String::new(),
        };
        let nodule = q.normalize(&nodule);
        assert_eq!(q.visible(&nodule), vec![0, 1]);
        assert_eq!(nodule.choices[&q.questions[1].key()].value, "S");
        let mut part_solid = nodule.clone();
        part_solid.choices.extend([answer(&q, 1, 1)]);
        let part_solid = q.normalize(&part_solid);
        assert_eq!(q.visible(&part_solid), vec![0, 1, 2]);
        // Back to "cyst": the follow-up answers are dropped.
        let mut cyst = part_solid.clone();
        cyst.choices.extend([answer(&q, 0, 2)]);
        let cyst = q.normalize(&cyst);
        assert_eq!(cyst.choices.len(), 1);
        let (question, choice) = q.label(&cyst).unwrap();
        assert!(question.is_label);
        assert_eq!(
            (choice.code.meaning.as_str(), choice.color),
            ("Cyst", Some([0, 0, 255]))
        );
    }

    #[test]
    fn answers_survive_a_report() {
        let q = lung();
        let answers = q.normalize(&Answers {
            choices: [answer(&q, 0, 1), answer(&q, 1, 1), answer(&q, 2, 1)].into(),
            comment: "Lobe supérieur droit".into(),
        });
        let segment = SegmentRef {
            seg: ImageRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
                sop_instance_uid: "9.8.7".into(),
                frames: Vec::new(),
                segment: Some(2),
                presentation: None,
            },
            label: "Pulmonary nodule".into(),
            source_series_uid: "1.2.3".into(),
        };
        let root = questionnaire_report(
            &q,
            Some("Lecteur^Un"),
            &[SegmentReport {
                segment: segment.clone(),
                answers: answers.clone(),
                extra: Vec::new(),
            }],
        );
        let group = &tid1500::measurement_groups(&root)[0];
        assert_eq!(
            group
                .child(&codes::finding())
                .and_then(ContentItem::code)
                .map(|c| c.meaning.as_str()),
            Some("Pulmonary nodule")
        );
        let back = answers_from_report(&q, &root);
        assert_eq!(back, vec![(segment.seg, answers)]);
    }

    fn zone(group_uid: &str, label: &str) -> ZoneRef {
        ZoneRef {
            ann: CompositeRef {
                sop_class_uid: crate::ann::ANN_SOP_CLASS.into(),
                sop_instance_uid: "7.7.7".into(),
            },
            group_uid: group_uid.into(),
            label: label.into(),
            source_series_uid: "1.2.3".into(),
        }
    }

    #[test]
    fn zone_report_round_trips() {
        let q = lung();
        let first = q.normalize(&Answers {
            choices: [answer(&q, 0, 1), answer(&q, 1, 1), answer(&q, 2, 0)].into(),
            comment: "Bord net".into(),
        });
        let second = q.normalize(&Answers {
            choices: [answer(&q, 0, 2)].into(),
            comment: String::new(),
        });
        let root = zone_questionnaire_report(
            &q,
            Some("Path^Ologist"),
            &[
                (zone("2.25.1", "Zone 1"), first.clone()),
                (zone("2.25.2", "Zone 2"), second.clone()),
            ],
        );
        // Through DICOM and back.
        let source = crate::ann::tests::source();
        let encoded =
            crate::sr::encode_sr(&root, &source, &[], &crate::sr::SrOptions::default()).unwrap();
        let decoded = crate::sr::decode_sr(&encoded.part10).unwrap();
        assert_eq!(decoded.root, root);
        let back = zone_answers_from_report(&q, &decoded.root);
        assert_eq!(
            back,
            vec![
                ("7.7.7".to_owned(), "2.25.1".to_owned(), first),
                ("7.7.7".to_owned(), "2.25.2".to_owned(), second),
            ]
        );
    }

    #[test]
    fn no_segment_report_round_trips() {
        let q = lung();
        let root = no_segment_report(&q, Some("Lecteur^Un"), "1.2.3");
        assert!(tid1500::measurement_groups(&root).is_empty());
        assert!(root.child(&codes::imaging_measurements()).is_none());
        let finding = tid1500::qualitative_evaluations(&root)
            .iter()
            .find(|e| e.concept.as_ref() == Some(&q.questions[0].concept))
            .and_then(ContentItem::code);
        assert_eq!(finding, Some(&codes::no_abnormality_detected()));
        let source = crate::ann::tests::source();
        let encoded =
            crate::sr::encode_sr(&root, &source, &[], &crate::sr::SrOptions::default()).unwrap();
        let decoded = crate::sr::decode_sr(&encoded.part10).unwrap();
        assert_eq!(decoded.root, root);
        assert_eq!(no_segment_reported(&decoded.root).as_deref(), Some("1.2.3"));
        assert!(answers_from_report(&q, &decoded.root).is_empty());
        // A report of characterised segments is not one.
        let segment = SegmentRef {
            seg: ImageRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
                sop_instance_uid: "9.8.7".into(),
                frames: Vec::new(),
                segment: Some(1),
                presentation: None,
            },
            label: "S".into(),
            source_series_uid: "1.2.3".into(),
        };
        let answers = q.normalize(&Answers {
            choices: [answer(&q, 0, 1)].into(),
            comment: String::new(),
        });
        assert_eq!(
            no_segment_reported(&questionnaire_report(
                &q,
                None,
                &[SegmentReport {
                    segment,
                    answers,
                    extra: Vec::new()
                }]
            )),
            None
        );
    }

    #[test]
    fn segment_and_zone_reports_ignore_each_other() {
        let q = lung();
        let answers = q.normalize(&Answers {
            choices: [answer(&q, 0, 1)].into(),
            comment: String::new(),
        });
        let zones = zone_questionnaire_report(&q, None, &[(zone("2.25.1", "Z"), answers.clone())]);
        assert!(answers_from_report(&q, &zones).is_empty());
        let segment = SegmentRef {
            seg: ImageRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
                sop_instance_uid: "9.8.7".into(),
                frames: Vec::new(),
                segment: Some(1),
                presentation: None,
            },
            label: "S".into(),
            source_series_uid: "1.2.3".into(),
        };
        let segments = questionnaire_report(
            &q,
            None,
            &[SegmentReport {
                segment,
                answers,
                extra: Vec::new(),
            }],
        );
        assert!(zone_answers_from_report(&q, &segments).is_empty());
    }
}

#[cfg(test)]
mod long_codes {
    use super::*;
    use serde_json::json;

    /// PARADIM's lung screening codes: a 24-character scheme (SH holds 16)
    /// and meanings over the 64 characters of LO, clipped by the encoder.
    fn paradim() -> Questionnaire {
        let long =
            "Juxtapleural nodule with smooth margins; and oval, lentiform, or triangular shape";
        Questionnaire::from_json(&json!([
            {
                "ConceptNameCodeSequence": {"value": "121071", "schemeDesignator": "SCT", "meaning": "Finding"},
                "isSegmentationLabel": true,
                "choices": [
                    {"value": "RID50151", "schemeDesignator": "RadLex", "meaning": "solid pulmonary nodule"},
                    {"value": "107", "schemeDesignator": "ParadimLungScreening2025", "meaning": "atypical cyst"}
                ]
            },
            {
                "ConceptNameCodeSequence": {"value": "104", "schemeDesignator": "ParadimLungScreening2025", "meaning": long},
                "choices": [
                    {"value": "RID28475", "schemeDesignator": "RadLex", "meaning": "no"},
                    {"value": "100", "schemeDesignator": "ParadimLungScreening2025", "meaning": "N/A"}
                ]
            }
        ]))
        .unwrap()
    }

    #[test]
    fn answers_with_codes_longer_than_their_vr_round_trip() {
        let q = paradim();
        let answers = q.normalize(&Answers {
            choices: [
                (q.questions[0].key(), q.questions[0].choices[1].code.clone()),
                (q.questions[1].key(), q.questions[1].choices[1].code.clone()),
            ]
            .into(),
            comment: String::new(),
        });
        let segment = SegmentRef {
            seg: ImageRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
                sop_instance_uid: "9.8.7".into(),
                frames: Vec::new(),
                segment: Some(1),
                presentation: None,
            },
            label: "atypical cyst".into(),
            source_series_uid: "1.2.3".into(),
        };
        let root = questionnaire_report(
            &q,
            None,
            &[SegmentReport {
                segment,
                answers: answers.clone(),
                extra: Vec::new(),
            }],
        );
        let source = crate::ann::tests::source();
        let encoded =
            crate::sr::encode_sr(&root, &source, &[], &crate::sr::SrOptions::default()).unwrap();
        let decoded = crate::sr::decode_sr(&encoded.part10).unwrap();
        let back = answers_from_report(&q, &decoded.root);
        assert_eq!(back.len(), 1);
        // The configured codes, not their clipped DICOM form.
        assert_eq!(back[0].1, answers);
    }
}
