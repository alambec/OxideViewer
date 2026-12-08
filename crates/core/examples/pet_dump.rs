//! Prints what the core reads from a PET series, as JSON, for the
//! independent SUV check (`scripts/highdicom/check_pt.py`,
//! `scripts/check-highdicom.sh --pt`):
//! `cargo run -p oxideviewer-core --example pet_dump -- <file.dcm>...`
//! (files that are not PET images are skipped) prints
//! `{ factor, unit, reference, decay_s, slopes, suv: { "x,y,z": SUV } }`
//! with the SUV of the nearest voxel at the points given in `POINTS`.

use dicom_dictionary_std::tags;
use oxideviewer_core::fusion::value_at;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::image::decode_native;
use oxideviewer_core::json::{DicomJson, tag_key};
use oxideviewer_core::pet::{PetInfo, PetScale, is_pet};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::{InstanceMeta, sort_instances};
use oxideviewer_core::volume::Volume;
use serde_json::{Map, Value, json};

/// Points of the seeded phantom: lesion B, sphere A, body, air.
const POINTS: [[f64; 3]; 4] = [
    [40.0, 40.0, 64.0],
    [0.0, 0.0, 64.0],
    [-80.0, 0.0, 64.0],
    [120.0, 120.0, 64.0],
];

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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut instances = Vec::new();
    let mut pixels = std::collections::HashMap::new();
    for path in std::env::args().skip(1) {
        let bytes = std::fs::read(&path)?;
        let obj = dicom_object::from_reader(&bytes[128..])?;
        let meta = InstanceMeta::from_json(&DicomJson::from_value(to_json(&obj))?)?;
        if !is_pet(&meta) {
            continue;
        }
        let data = obj.element(tags::PIXEL_DATA)?.to_bytes()?.to_vec();
        pixels.insert(meta.sop_instance_uid.clone(), data);
        instances.push(meta);
    }
    sort_instances(&mut instances);
    let stack = ImageStack::from_series(instances);
    let info = PetInfo::from_instances(&stack.instances);
    let (scale, suv) = PetScale::of(&info);
    let frames: Vec<Vec<f32>> = stack
        .instances
        .iter()
        .map(|m| {
            let frame = decode_native(
                &pixels[&m.sop_instance_uid],
                m.pixel.as_ref().expect("PET pixels"),
            )
            .expect("native PET pixels");
            frame.modality_values(&m.modality_lut)
        })
        .collect();
    let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
    let volume = Volume::from_stack(&stack, &refs, 1 << 30)?;
    let mut values = Map::new();
    for p in POINTS {
        let v =
            value_at(&volume, Vec3::new(p[0], p[1], p[2])).map(|v| scale.to_display(f64::from(v)));
        values.insert(format!("{:.1},{:.1},{:.1}", p[0], p[1], p[2]), json!(v));
    }
    let suv = suv.as_ref().ok();
    let out = json!({
        "factor": scale.factor,
        "unit": scale.unit.label(),
        "reference": suv.map(|f| format!("{:?}", f.reference)),
        "decay_s": suv.map(|f| f.decay_s),
        "slopes": stack.instances.iter().map(|m| m.modality_lut.slope).collect::<Vec<_>>(),
        "suv": values,
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}
