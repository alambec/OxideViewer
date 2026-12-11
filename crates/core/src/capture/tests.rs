use super::*;
use crate::geometry::Vec3;
use crate::image::decode_native;
use crate::json::{DicomJson, tag_key};
use dicom_object::InMemDicomObject;
use serde_json::{Map, Value, json};

const STUDY: &str = "1.2.3";
const FRAME: &str = "1.2.3.9";

fn source(modality: &str, extra: Value) -> InstanceMeta {
    let mut ds = json!({
        "0020000D": {"vr": "UI", "Value": [STUDY]},
        "0020000E": {"vr": "UI", "Value": ["1.2.3.4"]},
        "00080018": {"vr": "UI", "Value": ["1.2.3.4.5"]},
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
        "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^Jane"}]},
        "00100020": {"vr": "LO", "Value": ["PID-1"]},
        "00080020": {"vr": "DA", "Value": ["20261030"]},
        "00080030": {"vr": "TM", "Value": ["101500"]},
        "00080060": {"vr": "CS", "Value": [modality]},
        "00200052": {"vr": "UI", "Value": [FRAME]}
    });
    if let (Some(ds), Value::Object(extra)) = (ds.as_object_mut(), extra) {
        ds.extend(extra);
    }
    InstanceMeta::from_json(&DicomJson::from_value(ds).unwrap()).unwrap()
}

/// An oblique plane: rows along (1, 1, 0)/√2, columns along −z, 0.5 × 0.8 mm pixels.
fn oblique() -> ImagePlane {
    let r = std::f64::consts::FRAC_1_SQRT_2;
    ImagePlane {
        position: Vec3::new(-10.25, 3.5, 64.0),
        row_cosines: Vec3::new(r, r, 0.0),
        col_cosines: Vec3::new(0.0, 0.0, -1.0),
        row_spacing: 0.8,
        col_spacing: 0.5,
        slice_thickness: None,
    }
}

/// The data set of a Part 10 file.
fn read(part10: &[u8]) -> InMemDicomObject {
    dicom_object::from_reader(&part10[128..])
        .unwrap()
        .into_inner()
}

/// What the viewer gets from WADO for `obj`: its attributes as DICOM JSON (strings), the
/// pixels apart.
fn metadata(obj: &InMemDicomObject) -> InstanceMeta {
    let mut map = Map::new();
    for e in obj.iter() {
        let tag = e.header().tag;
        let vr = e.header().vr();
        if tag == tags::PIXEL_DATA || vr == VR::SQ {
            continue;
        }
        let values: Vec<Value> = e
            .to_multi_str()
            .map(|v| {
                v.iter()
                    .map(|s| {
                        let s = s.trim_end_matches('\0').trim();
                        if vr == VR::PN {
                            json!({"Alphabetic": s})
                        } else {
                            Value::from(s)
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        map.insert(tag_key(tag), json!({"vr": vr.to_string(), "Value": values}));
    }
    InstanceMeta::from_json(&DicomJson::from_value(Value::Object(map)).unwrap()).unwrap()
}

/// The modality values of the image of `part10`, as the viewer decodes them.
fn values_of(part10: &[u8]) -> (InstanceMeta, Vec<f32>) {
    let obj = read(part10);
    let meta = metadata(&obj);
    let pixels = obj.element(tags::PIXEL_DATA).unwrap().to_bytes().unwrap();
    let frame = decode_native(&pixels, meta.pixel.as_ref().unwrap()).unwrap();
    let values = frame.modality_values(&meta.modality_lut);
    (meta, values)
}

fn str_of(obj: &InMemDicomObject, tag: Tag) -> String {
    obj.element(tag)
        .ok()
        .and_then(|e| e.to_str().ok())
        .map(|s| s.trim_end_matches(['\0', ' ']).to_owned())
        .unwrap_or_default()
}

#[test]
fn a_ct_plane_is_a_derived_ct_image_with_its_values_and_geometry() {
    // Trilinear values: fractional HU, from air to bone.
    let values: Vec<f32> = (0..12).map(|i| -1000.0 + 237.37 * i as f32).collect();
    let image = Reformatted {
        cols: 4,
        rows: 3,
        values: &values,
        plane: oblique(),
        thickness: Some(10.0),
        projection: Some(Projection::Maximum),
        window: Some((40.0, 400.0)),
    };
    let options = CaptureOptions {
        derivation: "MPR oblique de la série 1, MIP 10 mm".into(),
        content_date: "20261211".into(),
        content_time: "120000".into(),
        ..CaptureOptions::default()
    };
    let encoded = encode_reformatted(&source("CT", json!({})), &image, &options).unwrap();
    assert_eq!(encoded.sop_class_uid, uids::CT_IMAGE_STORAGE);
    assert_eq!(encoded.modality, "CT");
    let obj = read(&encoded.part10);
    assert_eq!(str_of(&obj, tags::STUDY_INSTANCE_UID), STUDY);
    assert_eq!(str_of(&obj, tags::SERIES_INSTANCE_UID), encoded.series_uid);
    assert_eq!(str_of(&obj, tags::SOP_INSTANCE_UID), encoded.sop_uid);
    assert_eq!(str_of(&obj, tags::PATIENT_ID), "PID-1");
    assert_eq!(str_of(&obj, tags::FRAME_OF_REFERENCE_UID), FRAME);
    assert_eq!(
        str_of(&obj, tags::IMAGE_TYPE),
        "DERIVED\\SECONDARY\\REFORMATTED\\MIP"
    );
    assert_eq!(str_of(&obj, tags::SERIES_NUMBER), "406");
    assert_eq!(str_of(&obj, tags::RESCALE_TYPE), "HU");
    assert_eq!(
        str_of(&obj, tags::DERIVATION_DESCRIPTION),
        "MPR oblique de la série 1, MIP 10 mm"
    );
    // Read back as the viewer reads it: the plane, the window and the values.
    let (meta, back) = values_of(&encoded.part10);
    let plane = meta.plane.unwrap();
    let expected = oblique();
    assert!((plane.position - expected.position).norm() < 1e-9);
    assert!((plane.row_cosines - expected.row_cosines).norm() < 1e-9);
    assert!((plane.col_cosines - expected.col_cosines).norm() < 1e-9);
    assert_eq!((plane.row_spacing, plane.col_spacing), (0.8, 0.5));
    assert_eq!(plane.slice_thickness, Some(10.0));
    assert_eq!(
        meta.voi.first().map(|w| (w.center, w.width)),
        Some((40.0, 400.0))
    );
    let (lo, hi) = (values[0], values[11]);
    let step = (hi - lo) / 65535.0;
    for (a, b) in values.iter().zip(&back) {
        assert!((a - b).abs() <= step, "{a} → {b}");
    }
}

#[test]
fn integer_values_are_stored_as_they_are() {
    let values = [-1024.0f32, -3.0, 0.0, 3071.0];
    let image = Reformatted {
        cols: 2,
        rows: 2,
        values: &values,
        plane: oblique(),
        thickness: None,
        projection: None,
        window: None,
    };
    let encoded =
        encode_reformatted(&source("CT", json!({})), &image, &CaptureOptions::default()).unwrap();
    let obj = read(&encoded.part10);
    assert_eq!(
        str_of(&obj, tags::IMAGE_TYPE),
        "DERIVED\\SECONDARY\\REFORMATTED"
    );
    assert_eq!(str_of(&obj, tags::PIXEL_REPRESENTATION), "1");
    assert_eq!(str_of(&obj, tags::RESCALE_SLOPE), "1");
    assert_eq!(values_of(&encoded.part10).1, values);
}

#[test]
fn values_outside_the_volume_take_the_smallest() {
    let values = [f32::NAN, -500.0, 100.0, f32::INFINITY];
    let image = Reformatted {
        cols: 2,
        rows: 2,
        values: &values,
        plane: oblique(),
        thickness: None,
        projection: None,
        window: None,
    };
    let encoded =
        encode_reformatted(&source("CT", json!({})), &image, &CaptureOptions::default()).unwrap();
    assert_eq!(
        values_of(&encoded.part10).1,
        [-500.0, -500.0, 100.0, -500.0]
    );
    let none = [f32::NAN; 4];
    let empty = Reformatted {
        values: &none,
        ..image
    };
    assert_eq!(
        encode_reformatted(&source("CT", json!({})), &empty, &CaptureOptions::default()),
        Err(CaptureError::NoValue)
    );
}

#[test]
fn an_mr_plane_stays_an_mr_image_when_its_values_are_integers() {
    let mr = source(
        "MR",
        json!({
            "00180020": {"vr": "CS", "Value": ["SE", "IR"]},
            "00180021": {"vr": "CS", "Value": ["SK"]},
            "00180081": {"vr": "DS", "Value": ["12.5"]}
        }),
    );
    let values = [0.0f32, 150.0, 400.0, 1200.0];
    let image = Reformatted {
        cols: 2,
        rows: 2,
        values: &values,
        plane: oblique(),
        thickness: Some(1.0),
        projection: None,
        window: None,
    };
    let encoded = encode_reformatted(&mr, &image, &CaptureOptions::default()).unwrap();
    assert_eq!(encoded.sop_class_uid, uids::MR_IMAGE_STORAGE);
    let obj = read(&encoded.part10);
    assert_eq!(str_of(&obj, tags::SCANNING_SEQUENCE), "SE\\IR");
    assert_eq!(str_of(&obj, tags::SEQUENCE_VARIANT), "SK");
    assert_eq!(str_of(&obj, tags::ECHO_TIME), "12.5");
    assert!(
        obj.element(tags::RESCALE_SLOPE).is_err(),
        "no rescale in an MR image"
    );
    assert_eq!(values_of(&encoded.part10).1, values);
    // Fractional values: a Secondary Capture whose Modality LUT gives them back.
    let fractional = [0.5f32, 150.25, 400.0, 1200.75];
    let image = Reformatted {
        values: &fractional,
        ..image
    };
    let encoded = encode_reformatted(&mr, &image, &CaptureOptions::default()).unwrap();
    assert_eq!(encoded.sop_class_uid, uids::SECONDARY_CAPTURE_IMAGE_STORAGE);
    assert_eq!(encoded.modality, "MR");
    let obj = read(&encoded.part10);
    assert_eq!(str_of(&obj, tags::CONVERSION_TYPE), "WSD");
    assert_eq!(str_of(&obj, tags::RESCALE_TYPE), "US");
    let back = values_of(&encoded.part10).1;
    for (a, b) in fractional.iter().zip(&back) {
        assert!((a - b).abs() < 0.02, "{a} → {b}");
    }
}

#[test]
fn a_pet_plane_is_a_secondary_capture_of_its_values() {
    let values = [0.0f32, 2_500.5, 10_000.25, 13_510.0];
    let image = Reformatted {
        cols: 2,
        rows: 2,
        values: &values,
        plane: oblique(),
        thickness: None,
        projection: None,
        window: None,
    };
    let encoded =
        encode_reformatted(&source("PT", json!({})), &image, &CaptureOptions::default()).unwrap();
    assert_eq!(encoded.sop_class_uid, uids::SECONDARY_CAPTURE_IMAGE_STORAGE);
    let (meta, back) = values_of(&encoded.part10);
    assert!(meta.plane.is_some(), "its plane is kept");
    for (a, b) in values.iter().zip(&back) {
        assert!((a - b).abs() <= 13_510.0 / 65535.0, "{a} → {b}");
    }
}

#[test]
fn a_screen_capture_is_an_rgb_secondary_capture() {
    let rgb: Vec<u8> = (0..3 * 3 * 2).map(|i| (i * 13) as u8).collect();
    let options = CaptureOptions {
        series_uid: "1.2.3.406".into(),
        instance_number: 3,
        derivation: "Rendu 3D de la série 1".into(),
        ..CaptureOptions::default()
    };
    let encoded = encode_screen(&source("CT", json!({})), &rgb, 3, 2, &options).unwrap();
    assert_eq!(encoded.series_uid, "1.2.3.406");
    let obj = read(&encoded.part10);
    assert_eq!(
        str_of(&obj, tags::SOP_CLASS_UID),
        uids::SECONDARY_CAPTURE_IMAGE_STORAGE
    );
    assert_eq!(str_of(&obj, tags::IMAGE_TYPE), "DERIVED\\SECONDARY");
    assert_eq!(str_of(&obj, tags::INSTANCE_NUMBER), "3");
    assert_eq!(str_of(&obj, tags::PHOTOMETRIC_INTERPRETATION), "RGB");
    let meta = metadata(&obj);
    assert!(meta.plane.is_none());
    let pixels = obj.element(tags::PIXEL_DATA).unwrap().to_bytes().unwrap();
    let frame = decode_native(&pixels, meta.pixel.as_ref().unwrap()).unwrap();
    assert_eq!((frame.width, frame.height), (3, 2));
    assert_eq!(&pixels[..rgb.len()], &rgb[..]);
}

#[test]
fn sizes_and_lengths_are_checked() {
    let source = source("CT", json!({}));
    let options = CaptureOptions::default();
    assert_eq!(
        encode_screen(&source, &[0; 5], 1, 2, &options),
        Err(CaptureError::BadLength(5, 2))
    );
    assert_eq!(
        encode_screen(&source, &[], 0, 0, &options),
        Err(CaptureError::BadSize)
    );
    let values = [0.0f32; 3];
    let image = Reformatted {
        cols: 2,
        rows: 2,
        values: &values,
        plane: oblique(),
        thickness: None,
        projection: None,
        window: None,
    };
    assert_eq!(
        encode_reformatted(&source, &image, &options),
        Err(CaptureError::BadLength(3, 4))
    );
}
