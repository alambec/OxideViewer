//! An RT Dose and its RT Plan written by another producer (pydicom, see
//! `scripts/highdicom/make_rtdose_fixture.py`), read by the core: frames
//! placed by an absolute Grid Frame Offset Vector, 32-bit doses through
//! Dose Grid Scaling, and the reference dose of a FRACTION dose (the
//! prescription divided by the fractions planned).

use dicom_dictionary_std::tags;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::image::{decode_native, frame_byte_len};
use oxideviewer_core::json::{DicomJson, tag_key};
use oxideviewer_core::rtdose::{DoseInfo, DoseSummation, DoseUnits, GridOffsets, is_rtdose};
use oxideviewer_core::rtplan::{ReferenceSource, decode_rtplan, reference_dose};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::InstanceMeta;
use serde_json::{Map, Value, json};

const DOSE: &[u8] = include_bytes!("fixtures/rtdose/dose.dcm");
const PLAN: &[u8] = include_bytes!("fixtures/rtdose/plan.dcm");
const EXPECTED: &str = include_str!("fixtures/rtdose/expected.json");

/// DICOM JSON of a dataset, values as strings, without the pixel data.
fn to_json(obj: &dicom_object::InMemDicomObject) -> Value {
    let mut map = Map::new();
    for elem in obj.iter() {
        let tag = elem.header().tag;
        if tag == tags::PIXEL_DATA {
            continue;
        }
        let value = match elem.items() {
            Some(items) => Value::Array(items.iter().map(to_json).collect()),
            None => Value::Array(
                elem.to_multi_str()
                    .map(|v| {
                        v.iter()
                            .map(|s| Value::from(s.trim_end_matches('\0').trim()))
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
        };
        map.insert(
            tag_key(tag),
            json!({"vr": elem.header().vr().to_string(), "Value": value}),
        );
    }
    Value::Object(map)
}

fn dose() -> (InstanceMeta, Vec<u8>) {
    let obj = dicom_object::from_reader(&DOSE[128..]).unwrap();
    let meta = InstanceMeta::from_json(&DicomJson::from_value(to_json(&obj)).unwrap()).unwrap();
    let pixels = obj
        .element(tags::PIXEL_DATA)
        .unwrap()
        .to_bytes()
        .unwrap()
        .to_vec();
    (meta, pixels)
}

fn expected() -> Value {
    serde_json::from_str(EXPECTED).unwrap()
}

#[test]
fn pydicom_dose_reads_as_a_fraction_dose() {
    let (meta, _) = dose();
    assert!(is_rtdose(&meta));
    let info = DoseInfo::from_instance(&meta);
    assert_eq!(info.summation, DoseSummation::Fraction);
    assert_eq!(info.units, DoseUnits::Gy);
    assert_eq!(info.scaling, Some(1e-6));
    assert_eq!(info.offsets, GridOffsets::Absolute);
    assert_eq!((info.frames, info.cols, info.rows), (5, 8, 6));
    assert_eq!(info.referenced_fraction_group, Some(1));
    assert_eq!(info.grid_problem(), None);
}

#[test]
fn absolute_offsets_place_the_frames() {
    let (meta, _) = dose();
    let stack = ImageStack::from_series(vec![meta]);
    let z: Vec<f64> = expected()["frame_z"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert_eq!(stack.len(), z.len());
    for (k, z) in z.iter().enumerate() {
        let plane = stack.plane(k).unwrap();
        assert_eq!(plane.position, Vec3::new(-20.0, -10.0, *z), "frame {k}");
    }
}

#[test]
fn doses_are_those_of_the_other_writer() {
    let (meta, pixels) = dose();
    let pixel = meta.pixel.clone().unwrap();
    let stack = ImageStack::from_series(vec![meta.clone()]);
    let len = frame_byte_len(&pixel).unwrap();
    let frames: Vec<Vec<f32>> = pixels
        .chunks(len)
        .map(|f| {
            decode_native(f, &pixel)
                .unwrap()
                .modality_values(&meta.modality_lut)
        })
        .collect();
    assert_eq!(frames.len(), 5);
    for voxel in expected()["doses"].as_array().unwrap() {
        let at = |key: &str| voxel[key].as_f64().unwrap();
        let (c, r, k) = (at("col") as usize, at("row") as usize, at("frame") as usize);
        // Pixel Spacing is rows then columns: 2 mm between rows, 2.5 between columns.
        let world = stack.plane(k).unwrap().pixel_to_world(c as f64, r as f64);
        assert!(
            (world - Vec3::new(at("x"), at("y"), at("z"))).norm() < 1e-9,
            "{voxel}"
        );
        let gy = f64::from(frames[k][r * 8 + c]);
        assert!((gy - at("gy")).abs() < 1e-6, "{voxel}: {gy}");
    }
}

#[test]
fn fraction_dose_reference_is_the_prescription_per_fraction() {
    let (meta, _) = dose();
    let info = DoseInfo::from_instance(&meta);
    let plan = decode_rtplan(PLAN).unwrap();
    let expected = expected();
    assert_eq!(plan.prescription(), expected["prescription"].as_f64());
    assert_eq!(
        plan.fractions(Some(1)).map(f64::from),
        expected["fractions"].as_f64()
    );
    let reference = reference_dose(&info, Ok(&plan), 2.9, None);
    assert!((reference.gy - expected["reference_gy"].as_f64().unwrap()).abs() < 1e-12);
    assert_eq!(
        reference.source,
        ReferenceSource::Prescription {
            plan_label: "Plan fixture".into(),
            per_fraction: true,
        }
    );
}
