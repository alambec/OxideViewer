//! Writes two Key Object Selection documents as the viewer stores them, and
//! what a reader should find in them, for the highdicom check:
//! `cargo run -p oxideviewer-core --example ko_fixture -- <dir>` writes
//! `<dir>/kos-of-interest.dcm`, `<dir>/kos-for-teaching.dcm` and
//! `<dir>/expected.json` (see `scripts/highdicom/check_ko.py` and
//! `scripts/check-highdicom.sh --ko`).
//!
//! Both documents are in one series (405, « Images clés »), one title each:
//! - « Of Interest » (instance 1): two CT slices, frame 7 of an RT Dose and
//!   a slice with a presentation state; description and observer;
//! - « For Teaching » (instance 2): a CT slice and a slice with another
//!   presentation state; neither description nor observer.
//!
//! The referenced instances are synthetic (UIDs under the root of the
//! fixtures): the documents only refer to them. What `expected.json` says is
//! derived here from the references, not from the encoder's output; only the
//! SOP Instance UIDs of the documents are random, the check reads them.

use oxideviewer_core::json::DicomJson;
use oxideviewer_core::kos::{KeyImageRef, KeyObjectTitle, KosOptions, encode_kos};
use oxideviewer_core::sr::Evidence;
use oxideviewer_core::study::InstanceMeta;
use serde_json::{Value, json};

const ROOT: &str = "1.2.826.0.1.3680043.10.511.8";
const CT: &str = "1.2.840.10008.5.1.4.1.1.2";
const RTDOSE: &str = "1.2.840.10008.5.1.4.1.1.481.2";
const GSPS: &str = "1.2.840.10008.5.1.4.1.1.11.1";
const DESCRIPTION: &str = "Sphères du fantôme";
const OBSERVER: &str = "Martin^Jean";
const DATE: &str = "20261120";
const TIME: &str = "143000";

fn uid(suffix: &str) -> String {
    format!("{ROOT}.{suffix}")
}

fn evidence(series: &str, class: &str, sop: &str) -> Evidence {
    Evidence {
        study_uid: uid("1"),
        series_uid: uid(series),
        sop_class_uid: class.into(),
        sop_instance_uid: uid(sop),
    }
}

fn plain(image: Evidence) -> KeyImageRef {
    KeyImageRef {
        image,
        frames: Vec::new(),
        presentation: None,
    }
}

fn evidence_json(e: &Evidence) -> Value {
    json!({
        "study_uid": e.study_uid,
        "series_uid": e.series_uid,
        "sop_class_uid": e.sop_class_uid,
        "sop_instance_uid": e.sop_instance_uid,
    })
}

fn image_json(r: &KeyImageRef) -> Value {
    json!({
        "image": evidence_json(&r.image),
        "frames": r.frames,
        "presentation": r.presentation.as_ref().map(evidence_json),
    })
}

/// The instances the document must list in its evidence: every image and
/// every presentation state, each once.
fn expected_evidence(images: &[KeyImageRef]) -> Vec<Value> {
    let mut all: Vec<&Evidence> = images
        .iter()
        .flat_map(|r| std::iter::once(&r.image).chain(&r.presentation))
        .collect();
    all.sort_by(|a, b| a.sop_instance_uid.cmp(&b.sop_instance_uid));
    all.dedup_by(|a, b| a.sop_instance_uid == b.sop_instance_uid);
    all.into_iter().map(evidence_json).collect()
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("usage: ko_fixture <dir>"));
    std::fs::create_dir_all(&dir).expect("output directory");
    let study = uid("1");
    let series = uid("20");
    let first = evidence("10", CT, "10.33");
    let source = InstanceMeta::from_json(
        &DicomJson::from_value(json!({
            "0020000D": {"vr": "UI", "Value": [study]},
            "0020000E": {"vr": "UI", "Value": [first.series_uid]},
            "00080018": {"vr": "UI", "Value": [first.sop_instance_uid]},
            "00080016": {"vr": "UI", "Value": [CT]},
            "00080060": {"vr": "CS", "Value": ["CT"]},
            "00200010": {"vr": "SH", "Value": ["1"]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Phantom^OxideViewer"}]},
            "00100020": {"vr": "LO", "Value": ["OXIDEVIEWER-KO"]},
            "00080020": {"vr": "DA", "Value": ["20261120"]},
            "00080030": {"vr": "TM", "Value": ["101500"]},
        }))
        .expect("object"),
    )
    .expect("instance");

    struct Case {
        file: &'static str,
        title: KeyObjectTitle,
        images: Vec<KeyImageRef>,
        description: &'static str,
        observer: Option<&'static str>,
        instance_number: i32,
    }
    let cases = [
        Case {
            file: "kos-of-interest.dcm",
            title: KeyObjectTitle::OfInterest,
            images: vec![
                plain(evidence("10", CT, "10.10")),
                plain(first.clone()),
                KeyImageRef {
                    image: evidence("12", RTDOSE, "12.1"),
                    frames: vec![7],
                    presentation: None,
                },
                KeyImageRef {
                    presentation: Some(evidence("11", GSPS, "11.1")),
                    ..plain(evidence("10", CT, "10.32"))
                },
            ],
            description: DESCRIPTION,
            observer: Some(OBSERVER),
            instance_number: 1,
        },
        Case {
            file: "kos-for-teaching.dcm",
            title: KeyObjectTitle::ForTeaching,
            images: vec![
                plain(evidence("10", CT, "10.50")),
                KeyImageRef {
                    presentation: Some(evidence("11", GSPS, "11.2")),
                    ..plain(evidence("10", CT, "10.31"))
                },
            ],
            description: "",
            observer: None,
            instance_number: 2,
        },
    ];

    let mut documents = Vec::new();
    for case in &cases {
        let encoded = encode_kos(
            &case.title,
            &case.images,
            case.description,
            &source,
            &KosOptions {
                series_uid: series.clone(),
                instance_number: case.instance_number,
                content_date: DATE.into(),
                content_time: TIME.into(),
                institution: Some("CHU Exemple".into()),
                observer: case.observer.map(str::to_owned),
                ..KosOptions::default()
            },
        )
        .expect("the fixture encodes");
        std::fs::write(dir.join(case.file), &encoded.part10).expect("write the document");
        let code = case.title.code();
        documents.push(json!({
            "file": case.file,
            "sop_instance_uid": encoded.sop_uid,
            "title": [code.value, code.scheme, case.title.meaning()],
            "description": (!case.description.is_empty()).then_some(case.description),
            "observer": case.observer,
            "instance_number": case.instance_number,
            "images": case.images.iter().map(image_json).collect::<Vec<_>>(),
            "evidence": expected_evidence(&case.images),
        }));
    }
    let expected = json!({
        "study_uid": study,
        "series_uid": series,
        "series_number": 405,
        "series_description": "Images clés",
        "institution": "CHU Exemple",
        "content_date": DATE,
        "content_time": TIME,
        "patient_id": "OXIDEVIEWER-KO",
        "documents": documents,
    });
    std::fs::write(
        dir.join("expected.json"),
        serde_json::to_string_pretty(&expected).expect("json"),
    )
    .expect("write expected.json");
    println!("wrote {} documents to {}", cases.len(), dir.display());
}
