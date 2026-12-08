//! Writes an ANN (zones and measurements of a synthetic 3000×2000 slide at
//! 0.25 µm per pixel) and what a reader should find in it, for the
//! highdicom check: `cargo run -p oxideviewer-core --example ann_fixture -- <dir>`
//! writes `<dir>/ann.dcm`, `<dir>/sr.dcm` (questionnaire answered for each
//! zone), `<dir>/segment_sr.dcm` (a segment's measurements and Lung-RADS category) and `<dir>/expected.json`
//! (see `scripts/highdicom/check_ann.py` and `scripts/check-highdicom.sh`).

use oxideviewer_core::ann::{AnnOptions, encode_ann};
use oxideviewer_core::annotation::{Annotation, AnnotationKind};
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::json::DicomJson;
use oxideviewer_core::lung_rads::{Category, LungRadsConfig, category_item, chosen_item};
use oxideviewer_core::questionnaire::{
    Answers, Questionnaire, SegmentRef, SegmentReport, ZoneRef, questionnaire_report,
    zone_questionnaire_report,
};
use oxideviewer_core::seg::Code;
use oxideviewer_core::seg::metrics::{SegmentMetrics, SolidMetrics, ValueStats, report_items};
use oxideviewer_core::sr::{CompositeRef, ImageRef, SrOptions, encode_sr};
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::zone::{MultiPolygon, Polygon, Zone, capsule, difference, keyhole, union};
use serde_json::json;

const SPACING_MM: f64 = 0.00025;

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Polygon {
    Polygon {
        exterior: vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)],
        holes: Vec::new(),
    }
}

fn annotation(kind: AnnotationKind, points: &[(f64, f64)], label: &str) -> Annotation {
    Annotation {
        id: 0,
        kind,
        series_uid: String::new(),
        sop_uid: "1.2.826.0.1.3680043.10.511.3.1".into(),
        frame: 1,
        slice: 0,
        points: points.iter().map(|&(x, y)| Vec3::new(x, y, 0.0)).collect(),
        label: label.into(),
        ..Default::default()
    }
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("usage: ann_fixture <dir>"));
    let source = InstanceMeta::from_json(
        &DicomJson::from_value(json!({
            "0020000D": {"vr": "UI", "Value": ["1.2.826.0.1.3680043.10.511.3.2"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.826.0.1.3680043.10.511.3.3"]},
            "00080018": {"vr": "UI", "Value": ["1.2.826.0.1.3680043.10.511.3.1"]},
            "00080016": {"vr": "UI", "Value": [oxideviewer_core::wsi::VL_WSI_SOP_CLASS]},
            "00080060": {"vr": "CS", "Value": ["SM"]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Phantom^OxideViewer"}]},
            "00100020": {"vr": "LO", "Value": ["OXIDEVIEWER-SLIDE"]},
            "00080020": {"vr": "DA", "Value": ["20261030"]},
            "00080030": {"vr": "TM", "Value": ["120000"]},
            "00400512": {"vr": "LO", "Value": ["SLIDE-1"]},
            "00400560": {"vr": "SQ", "Value": [{
                "00400551": {"vr": "LO", "Value": ["SPECIMEN-1"]},
                "00400554": {"vr": "UI", "Value": ["1.2.826.0.1.3680043.10.511.3.4"]}
            }]}
        }))
        .expect("object"),
    )
    .expect("instance");

    // A zone in two parts, and a zone with a hole.
    let mut tumour = Zone::new("Tumeur", [200, 30, 40]);
    tumour.kind = Code::new("108369006", "SCT", "Neoplasm");
    tumour.geometry = union(
        &union(&MultiPolygon::default(), &rect(100.0, 100.0, 300.0, 200.0)),
        &rect(500.0, 100.0, 600.0, 400.0),
    );
    let mut stroma = Zone::new("Stroma", [20, 180, 60]);
    stroma.geometry = difference(
        &union(
            &MultiPolygon::default(),
            &rect(1000.0, 1000.0, 1400.0, 1400.0),
        ),
        &capsule((1200.0, 1200.0), (1200.0, 1200.0), 50.0),
    );
    let zones = vec![tumour, stroma];
    let measures = vec![
        annotation(
            AnnotationKind::Length,
            &[(0.0, 0.0), (1400.0, 0.0)],
            "Longueur",
        ),
        annotation(
            AnnotationKind::Angle,
            &[(10.0, 0.0), (0.0, 0.0), (0.0, 7.0)],
            "Angle",
        ),
        annotation(
            AnnotationKind::EllipseRoi,
            &[(100.0, 100.0), (2100.0, 1100.0)],
            "Ellipse",
        ),
        annotation(
            AnnotationKind::RectangleRoi,
            &[(10.0, 10.0), (210.0, 110.0)],
            "Rectangle",
        ),
        annotation(AnnotationKind::Probe, &[(42.5, 17.25)], "Sonde"),
        annotation(
            AnnotationKind::Arrow,
            &[(5.0, 5.0), (50.0, 80.0)],
            "Regarder ici",
        ),
    ];
    let options = AnnOptions {
        series_number: 9001,
        series_description: "Zones (fixture)".into(),
        creator: Some("Fixture^OxideViewer".into()),
        ..AnnOptions::default()
    };
    let encoded = encode_ann(&zones, &measures, &source, Some(SPACING_MM), &options).expect("ANN");
    std::fs::create_dir_all(&dir).expect("output directory");
    std::fs::write(dir.join("ann.dcm"), &encoded.part10).expect("write ann.dcm");

    // Questionnaire report of the two zones.
    let questionnaire = Questionnaire::from_json(&json!([
        {
            "ConceptNameCodeSequence": {"value": "REGION", "schemeDesignator": "99OXIDEVIEWER", "meaning": "Type de région"},
            "isSegmentationLabel": true,
            "choices": [
                {"value": "108369006", "schemeDesignator": "SCT", "meaning": "Neoplasm"},
                {"value": "85756007", "schemeDesignator": "SCT", "meaning": "Tissue"}
            ]
        }
    ]))
    .expect("questionnaire");
    let answered: Vec<(ZoneRef, Answers)> = zones
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let question = &questionnaire.questions[0];
            let answers = Answers {
                choices: [(question.key(), question.choices[i].code.clone())].into(),
                comment: format!("Zone {}", i + 1),
            };
            let zone = ZoneRef {
                ann: CompositeRef {
                    sop_class_uid: oxideviewer_core::ann::ANN_SOP_CLASS.into(),
                    sop_instance_uid: encoded.sop_uid.clone(),
                },
                group_uid: z.uid.clone(),
                label: z.label.clone(),
                source_series_uid: source.series_uid.clone(),
            };
            (zone, answers)
        })
        .collect();
    let root = zone_questionnaire_report(&questionnaire, Some("Fixture^OxideViewer"), &answered);
    // Verified and complete, as « Terminer » writes it.
    let options = SrOptions {
        verifier: Some(oxideviewer_core::sr::Verifier {
            name: "Fixture^OxideViewer".into(),
            organization: Some("OxideViewer".into()),
            datetime: Some("20261103101500".into()),
        }),
        ..SrOptions::default()
    };
    let sr = encode_sr(&root, &source, &[], &options).expect("SR");
    std::fs::write(dir.join("sr.dcm"), &sr.part10).expect("write sr.dcm");

    // Questionnaire report of one segment with its measurements and category.
    let lung: serde_json::Value =
        serde_json::from_str(include_str!("../tests/data/lung_screening.json")).expect("JSON");
    let lung_questionnaire =
        Questionnaire::from_json(&lung["characteristicOptionsList"]).expect("questionnaire");
    let config =
        LungRadsConfig::from_json(&lung["lungRads"], &lung_questionnaire).expect("lungRads");
    let metrics = SegmentMetrics {
        voxels: 1000,
        volume_mm3: 1413.7,
        long_axis_mm: 30.0,
        short_axis_mm: 30.0,
        mean_diameter_mm: 30.0,
        axis_slice: 3,
        components_on_axis_slice: 1,
        values: Some(ValueStats {
            mean: 1000.0,
            std_dev: 12.5,
            min: 900.0,
            max: 1100.0,
        }),
        solid: Some(SolidMetrics {
            volume_mm3: 500.0,
            mean_diameter_mm: 9.9,
        }),
        in_pixels: false,
    };
    let mut extra = report_items(&metrics, "CT", "HU");
    extra.push(category_item(&config, Category::C4X));
    extra.push(chosen_item());
    let segment_report = SegmentReport {
        segment: SegmentRef {
            seg: ImageRef {
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.66.4".into(),
                sop_instance_uid: "2.25.123456789".into(),
                frames: Vec::new(),
                segment: Some(1),
                presentation: None,
            },
            label: "Nodule".into(),
            source_series_uid: source.series_uid.clone(),
        },
        answers: Answers::default(),
        extra,
    };
    let seg_root = questionnaire_report(&lung_questionnaire, None, &[segment_report]);
    let seg_sr = encode_sr(&seg_root, &source, &[], &SrOptions::default()).expect("segment SR");
    std::fs::write(dir.join("segment_sr.dcm"), &seg_sr.part10).expect("write segment_sr.dcm");

    let points = |p: &[(f64, f64)]| p.iter().map(|&(x, y)| vec![x, y]).collect::<Vec<_>>();
    let mut groups: Vec<serde_json::Value> = zones
        .iter()
        .map(|z| {
            json!({
                "label": z.label,
                "uid": z.uid,
                "graphic": "POLYGON",
                "annotations": z.geometry.0.iter().map(|p| points(&keyhole(p))).collect::<Vec<_>>(),
            })
        })
        .collect();
    let measured = [
        (
            "POLYLINE",
            vec![(0.0, 0.0), (1400.0, 0.0)],
            Some(("um", 350.0)),
        ),
        (
            "POLYLINE",
            vec![(10.0, 0.0), (0.0, 0.0), (0.0, 7.0)],
            Some(("deg", 90.0)),
        ),
        (
            "ELLIPSE",
            vec![
                (100.0, 600.0),
                (2100.0, 600.0),
                (1100.0, 100.0),
                (1100.0, 1100.0),
            ],
            Some(("um2", std::f64::consts::PI * 250.0 * 125.0)),
        ),
        (
            "RECTANGLE",
            vec![(10.0, 10.0), (210.0, 10.0), (210.0, 110.0), (10.0, 110.0)],
            Some(("um2", 50.0 * 25.0)),
        ),
        ("POINT", vec![(42.5, 17.25)], None),
        ("POLYLINE", vec![(5.0, 5.0), (50.0, 80.0)], None),
    ];
    for (m, (graphic, p, value)) in measures.iter().zip(measured) {
        groups.push(json!({
            "label": m.label,
            "graphic": graphic,
            "annotations": [points(&p)],
            "measurement": value.map(|(unit, v)| json!({"unit": unit, "value": v})),
        }));
    }
    let expected = json!({
        "sop_uid": encoded.sop_uid,
        "referenced_sop_uid": source.sop_instance_uid,
        "groups": groups,
        // Inside the stroma zone, and in its hole (rasterised).
        "inside": [1050, 1050],
        "hole": [1200, 1200],
        "holed_group": 1,
        "size": [3000, 2000],
        "segment_sr": {
            "nums": {
                "118565006": [1413.7, "mm3"],
                "103339001": [30.0, "mm"],
                "103340004": [30.0, "mm"],
                "MEANDIAM": [30.0, "mm"],
                "373098007": [1000.0, "[hnsf'U]"],
                "386136009": [12.5, "[hnsf'U]"],
                "SOLIDVOL": [500.0, "mm3"],
                "SOLIDDIAM": [9.9, "mm"],
            },
            "category": ["LUNGRADS", "LR4X"],
            "chosen": ["LRCHOSEN", "373066001"],
        },
    });
    std::fs::write(
        dir.join("expected.json"),
        serde_json::to_string_pretty(&expected).unwrap(),
    )
    .expect("write expected.json");
    println!("{}", dir.join("ann.dcm").display());
}
