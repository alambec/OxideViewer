//! Writes the images the viewer makes for key images of views no stored instance holds
//! (`core::capture`), for `scripts/check-highdicom.sh --capture` (dciodvfy and pydicom):
//! `cargo run -p oxideviewer-core --example capture_fixture -- <dir>` writes
//! - `ct-oblique-mip.dcm`: an oblique MIP of a CT (fractional HU, rescaled), window kept;
//! - `ct-plane.dcm`: a straight CT plane of integer HU (signed, slope 1);
//! - `mr-plane.dcm`: an MR plane of integer values (MR Image, no rescale);
//! - `pt-plane.dcm`: a PET plane in Bq/ml (a grey Secondary Capture with its Modality LUT);
//! - `capture-3d.dcm`: an RGB Secondary Capture of a 3D view;
//!
//! and `expected.json`: for each file, its class, size and a few values (modality values for
//! the planes, RGB for the capture) a reader must find.

use oxideviewer_core::capture::{
    CaptureOptions, Projection, Reformatted, encode_reformatted, encode_screen,
};
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::json::DicomJson;
use oxideviewer_core::study::InstanceMeta;
use serde_json::{Value, json};

const ROOT: &str = "1.2.826.0.1.3680043.10.511.9";

fn source(modality: &str, class: &str, extra: Value) -> InstanceMeta {
    let mut ds = json!({
        "0020000D": {"vr": "UI", "Value": [format!("{ROOT}.1")]},
        "0020000E": {"vr": "UI", "Value": [format!("{ROOT}.2")]},
        "00080018": {"vr": "UI", "Value": [format!("{ROOT}.3")]},
        "00080016": {"vr": "UI", "Value": [class]},
        "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Phantom^OxideViewer"}]},
        "00100020": {"vr": "LO", "Value": ["OXIDEVIEWER-PHANTOM"]},
        "00080020": {"vr": "DA", "Value": ["20261030"]},
        "00080030": {"vr": "TM", "Value": ["120000"]},
        "00200010": {"vr": "SH", "Value": ["1"]},
        "00200011": {"vr": "IS", "Value": [1]},
        "00080060": {"vr": "CS", "Value": [modality]},
        "00200052": {"vr": "UI", "Value": [format!("{ROOT}.4")]}
    });
    if let (Some(ds), Value::Object(extra)) = (ds.as_object_mut(), extra) {
        ds.extend(extra);
    }
    InstanceMeta::from_json(&DicomJson::from_value(ds).expect("an object")).expect("complete")
}

fn plane(oblique: bool) -> ImagePlane {
    let (c, s) = if oblique {
        (25f64.to_radians().cos(), 25f64.to_radians().sin())
    } else {
        (1.0, 0.0)
    };
    ImagePlane {
        position: Vec3::new(-127.5, 0.0, 127.0),
        row_cosines: Vec3::new(c, s, 0.0),
        col_cosines: Vec3::new(0.0, 0.0, -1.0),
        row_spacing: 2.0,
        col_spacing: 1.0,
        slice_thickness: None,
    }
}

/// `cols × rows` values: `f(column, row)`.
fn grid(cols: u32, rows: u32, f: impl Fn(u32, u32) -> f32) -> Vec<f32> {
    (0..rows)
        .flat_map(|r| (0..cols).map(move |c| (c, r)))
        .map(|(c, r)| f(c, r))
        .collect()
}

fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("usage: capture_fixture <dir>");
    std::fs::create_dir_all(&dir).expect("output directory");
    let options = |n: i32, derivation: &str| CaptureOptions {
        series_uid: format!("{ROOT}.406"),
        instance_number: n,
        content_date: "20261211".into(),
        content_time: "120000".into(),
        derivation: derivation.into(),
        ..CaptureOptions::default()
    };
    let ct = source(
        "CT",
        "1.2.840.10008.5.1.4.1.1.2",
        json!({"00180060": {"vr": "DS", "Value": [120]}}),
    );
    let mr = source(
        "MR",
        "1.2.840.10008.5.1.4.1.1.4",
        json!({
            "00180020": {"vr": "CS", "Value": ["SE"]},
            "00180021": {"vr": "CS", "Value": ["NONE"]},
            "00180023": {"vr": "CS", "Value": ["3D"]},
            "00180080": {"vr": "DS", "Value": [500]},
            "00180081": {"vr": "DS", "Value": [12]}
        }),
    );
    let pt = source("PT", "1.2.840.10008.5.1.4.1.1.128", json!({}));
    let (cols, rows) = (256u32, 64u32);
    let mut expected = serde_json::Map::new();
    let mut write = |name: &str, part10: Vec<u8>, entry: Value| {
        std::fs::write(format!("{dir}/{name}"), part10).expect("written");
        expected.insert(name.into(), entry);
    };
    let probes = [(0u32, 0u32), (100, 10), (128, 32), (255, 63)];
    let values_at = |values: &[f32]| -> Vec<Value> {
        probes
            .iter()
            .map(|&(c, r)| json!([c, r, values[(r * cols + c) as usize]]))
            .collect()
    };

    let mip = grid(cols, rows, |c, r| {
        -1000.0 + 3.7 * c as f32 + 11.25 * r as f32
    });
    let image = Reformatted {
        cols,
        rows,
        values: &mip,
        plane: plane(true),
        thickness: Some(10.0),
        projection: Some(Projection::Maximum),
        window: Some((40.0, 400.0)),
    };
    let e = encode_reformatted(
        &ct,
        &image,
        &options(1, "MPR coronal oblique de la série 1, MIP 10 mm"),
    )
    .expect("CT MIP");
    write(
        "ct-oblique-mip.dcm",
        e.part10,
        json!({"class": e.sop_class_uid, "rows": rows, "cols": cols, "values": values_at(&mip),
               "tolerance": (mip[(rows * cols - 1) as usize] - mip[0]) / 65535.0,
               "image_type": ["DERIVED", "SECONDARY", "REFORMATTED", "MIP"]}),
    );

    let hu = grid(cols, rows, |c, r| ((c as i32 - 128) * 8 + r as i32) as f32);
    let image = Reformatted {
        values: &hu,
        plane: plane(false),
        thickness: Some(1.0),
        projection: None,
        window: None,
        ..image
    };
    let e = encode_reformatted(&ct, &image, &options(2, "MPR coronal de la série 1")).expect("CT");
    write(
        "ct-plane.dcm",
        e.part10,
        json!({"class": e.sop_class_uid, "rows": rows, "cols": cols, "values": values_at(&hu),
               "tolerance": 0.0, "image_type": ["DERIVED", "SECONDARY", "REFORMATTED"]}),
    );

    let signal = grid(cols, rows, |c, r| (c * 4 + r) as f32);
    let image = Reformatted {
        values: &signal,
        ..image
    };
    let e = encode_reformatted(&mr, &image, &options(3, "MPR coronal de la série 1")).expect("MR");
    write(
        "mr-plane.dcm",
        e.part10,
        json!({"class": e.sop_class_uid, "rows": rows, "cols": cols, "values": values_at(&signal),
               "tolerance": 0.0, "image_type": ["DERIVED", "SECONDARY", "REFORMATTED"]}),
    );

    let activity = grid(cols, rows, |c, r| 37.5 * c as f32 + 0.25 * r as f32);
    let image = Reformatted {
        values: &activity,
        ..image
    };
    let e = encode_reformatted(&pt, &image, &options(4, "MPR coronal de la série 6")).expect("PT");
    write(
        "pt-plane.dcm",
        e.part10,
        json!({"class": e.sop_class_uid, "rows": rows, "cols": cols, "values": values_at(&activity),
               "tolerance": activity[(rows * cols - 1) as usize] / 65535.0,
               "image_type": ["DERIVED", "SECONDARY", "REFORMATTED"]}),
    );

    let (w, h) = (120u32, 80u32);
    let rgb: Vec<u8> = (0..h)
        .flat_map(|y| {
            (0..w).flat_map(move |x| [(x * 2) as u8, (y * 3) as u8, ((x + y) % 256) as u8])
        })
        .collect();
    let e = encode_screen(&ct, &rgb, w, h, &options(5, "Rendu 3D de la série 1")).expect("capture");
    let pixel = |x: u32, y: u32| {
        let i = ((y * w + x) * 3) as usize;
        json!([x, y, [rgb[i], rgb[i + 1], rgb[i + 2]]])
    };
    write(
        "capture-3d.dcm",
        e.part10,
        json!({"class": e.sop_class_uid, "rows": h, "cols": w,
               "rgb": [pixel(0, 0), pixel(60, 40), pixel(119, 79)],
               "image_type": ["DERIVED", "SECONDARY"]}),
    );

    std::fs::write(
        format!("{dir}/expected.json"),
        serde_json::to_string_pretty(&Value::Object(expected)).expect("JSON"),
    )
    .expect("written");
    println!("{dir}");
}
