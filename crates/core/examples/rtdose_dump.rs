//! Prints what the core reads from an RT Dose series and its plan, as JSON,
//! for the independent check (`scripts/highdicom/check_rtdose.py`,
//! `scripts/check-highdicom.sh --rtdose`):
//! `cargo run -p oxideviewer-core --example rtdose_dump -- <file.dcm>...`
//! (files that are neither RT Dose nor RT Plan are skipped) prints
//! `{ instances: [{ sop, summation, units, scaling, frames, offsets }],
//! plan: { label, prescription, fractions }, reference, reference_source,
//! maximum, dose_at: { "x,y,z": Gy }, areas_z64: { "95": mm², "50": mm² } }`
//! for the instance the viewer shows first (`choose_instance`): the dose at
//! `POINTS` by trilinear interpolation of its volume, and the areas of the
//! 95 % and 50 % isodoses on its own frame at z = 64.

use dicom_dictionary_std::tags;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::image::{decode_native, frame_byte_len};
use oxideviewer_core::isodose::isolines;
use oxideviewer_core::json::{DicomJson, tag_key};
use oxideviewer_core::rtdose::{DoseInfo, choose_instance, is_rtdose};
use oxideviewer_core::rtplan::{
    PlanUnavailable, RTPLAN_SOP_CLASS, RtPlan, decode_rtplan, reference_dose,
};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::{InstanceMeta, sort_instances};
use oxideviewer_core::volume::VolumeBuilder;
use serde_json::{Map, Value, json};

/// Points of the seeded dose: sphere A centre, water, sphere A, air, two
/// points off the central plane.
const POINTS: [[f64; 3]; 6] = [
    [0.0, 0.0, 64.0],
    [-80.0, 0.0, 64.0],
    [-24.0, 0.0, 64.0],
    [0.0, -115.0, 64.0],
    [10.0, 20.0, 30.0],
    [-50.0, 40.0, 100.0],
];

/// Isodose levels whose areas are printed, in % of the reference dose.
const LEVELS: [f64; 2] = [95.0, 50.0];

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
    let mut plans: Vec<RtPlan> = Vec::new();
    let mut pixels = std::collections::HashMap::new();
    for path in std::env::args().skip(1) {
        let bytes = std::fs::read(&path)?;
        let obj = dicom_object::from_reader(&bytes[128..])?;
        let class = obj
            .element(tags::SOP_CLASS_UID)?
            .to_str()?
            .trim_end_matches('\0')
            .to_string();
        if class == RTPLAN_SOP_CLASS {
            plans.push(decode_rtplan(&bytes)?);
            continue;
        }
        let meta = InstanceMeta::from_json(&DicomJson::from_value(to_json(&obj))?)?;
        if !is_rtdose(&meta) {
            continue;
        }
        let data = obj.element(tags::PIXEL_DATA)?.to_bytes()?.to_vec();
        pixels.insert(meta.sop_instance_uid.clone(), data);
        instances.push(meta);
    }
    sort_instances(&mut instances);
    let stack = ImageStack::from_series(instances);
    let infos: Vec<DoseInfo> = stack
        .instances
        .iter()
        .map(DoseInfo::from_instance)
        .collect();
    let chosen = choose_instance(&infos).ok_or("no RT Dose among the files")?;
    let info = &infos[chosen];
    let meta = &stack.instances[chosen];
    let pixel = meta.pixel.as_ref().ok_or("RT Dose without pixels")?;

    // The volume of the chosen instance, frame after frame.
    let frames = stack.frames_of(chosen);
    let mut builder = VolumeBuilder::for_frames(&stack, frames.clone(), 1 << 30)?;
    let len = frame_byte_len(pixel).ok_or("frame too large")?;
    for (k, bytes) in pixels[&meta.sop_instance_uid].chunks(len).enumerate() {
        let frame = decode_native(bytes, pixel)?;
        builder.insert(k, &frame.modality_values(&meta.modality_lut));
    }
    let volume = builder.finish()?;
    let maximum = f64::from(volume.value_range().1);

    let plan = match &info.referenced_plan {
        None => Err(PlanUnavailable::NoReference),
        Some(sop) => plans
            .iter()
            .find(|p| &p.sop_uid == sop)
            .ok_or(PlanUnavailable::NotFound),
    };
    let fraction_group = info.referenced_fraction_group;
    let plan_json = plan.as_ref().ok().map(|p| {
        json!({
            "label": p.label,
            "prescription": p.prescription(),
            "fractions": p.fractions(fraction_group),
        })
    });
    let reference = reference_dose(info, plan.clone(), maximum, None);

    let mut doses = Map::new();
    for p in POINTS {
        let v = volume.sample_linear(Vec3::new(p[0], p[1], p[2]));
        doses.insert(
            format!("{:.1},{:.1},{:.1}", p[0], p[1], p[2]),
            json!(v.map(f64::from)),
        );
    }

    let mut areas = Map::new();
    let central = frames.clone().find(|&k| {
        stack
            .plane(k)
            .is_some_and(|p| (p.position.z - 64.0).abs() < 1e-6)
    });
    if let Some(k) = central {
        let plane = stack.plane(k).expect("a plane was found");
        let thresholds: Vec<f64> = LEVELS.iter().map(|l| reference.gy * l / 100.0).collect();
        let slice = isolines(
            &volume,
            &plane,
            (u32::from(pixel.columns), u32::from(pixel.rows)),
            &thresholds,
        );
        for (level, line) in LEVELS.iter().zip(&slice.lines) {
            areas.insert(format!("{level}"), json!(line.area_mm2));
        }
    }

    let out = json!({
        "instances": stack.instances.iter().zip(&infos).map(|(m, i)| json!({
            "sop": i.sop_uid,
            "summation": i.summation.key(),
            "units": i.units.label(),
            "scaling": i.scaling,
            "frames": i.frames,
            "offsets": m.raw.f64s(tags::GRID_FRAME_OFFSET_VECTOR),
        })).collect::<Vec<_>>(),
        "chosen": info.sop_uid,
        "plan": plan_json,
        "reference": reference.gy,
        "reference_source": reference.source.key(),
        "maximum": maximum,
        "dose_at": doses,
        "areas_z64": areas,
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}
