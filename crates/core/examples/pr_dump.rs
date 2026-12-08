//! Prints what the presentation state decoder reads from DICOM files, as JSON, for the
//! highdicom check (`scripts/highdicom/check_pr.py`, `scripts/check-highdicom.sh --pr`):
//! `cargo run -p oxideviewer-core --example pr_dump -- <file.dcm>...`
//! prints an object `{ "<file>": { kind, label, ... } }` (files that are not presentation states are skipped). Images are taken as 256 × 256.

use oxideviewer_core::pr::{LutShape, PrError, PrKind, PrVoi, ShutterColor, SizeMode, decode_pr};
use serde_json::{Map, Value, json};

fn kind_name(kind: &PrKind) -> String {
    match kind {
        PrKind::Grayscale => "grayscale".into(),
        PrKind::Color => "color".into(),
        PrKind::PseudoColor => "pseudo-color".into(),
        PrKind::XaXrf => "xa-xrf".into(),
        PrKind::Unsupported(class) => format!("unsupported:{class}"),
    }
}

/// `Ok(None)` for a file that is not a presentation state (skipped).
fn dump(bytes: &[u8]) -> Result<Option<Value>, String> {
    let pr = match decode_pr(bytes) {
        Err(PrError::NotPresentationState(_)) => return Ok(None),
        other => other.map_err(|e| e.to_string())?,
    };
    let mut images = Map::new();
    for reference in &pr.references {
        // A multiframe reference lists frames; others are single images.
        let frame = reference.frames.first().copied().unwrap_or(1);
        if let Some(p) = pr.for_image(&reference.sop_uid, frame, (256, 256)) {
            images.insert(
                reference.sop_uid.clone(),
                json!({
                    "graphics": p.graphics.len(),
                    "texts": p.texts.len(),
                    "overlays": p.overlays.len(),
                    "window": p.voi.map(|v| {
                        let w = v.window();
                        json!([w.center, w.width])
                    }),
                }),
            );
        }
    }
    Ok(Some(json!({
        "kind": kind_name(&pr.kind),
        "sop_class": pr.sop_class_uid,
        "sop_instance": pr.sop_instance_uid,
        "series": pr.series_uid,
        "label": pr.label,
        "description": pr.description,
        "creator": pr.creator,
        "date": pr.creation_date,
        "time": pr.creation_time,
        "references": pr.references.iter().map(|r| {
            json!({ "series": r.series_uid, "sop": r.sop_uid, "frames": r.frames })
        }).collect::<Vec<_>>(),
        "voi": pr.voi.iter().map(|v| {
            let w = v.value.window();
            json!({
                "images": v.images.iter().map(|i| i.sop_uid.clone()).collect::<Vec<_>>(),
                "center": w.center,
                "width": w.width,
                "table": matches!(v.value, PrVoi::Table(_)),
            })
        }).collect::<Vec<_>>(),
        "shape": match pr.presentation_lut {
            LutShape::Identity => "IDENTITY",
            LutShape::Inverse => "INVERSE",
        },
        "shutter": {
            "rectangle": pr.shutter.rectangle.map(|r| json!([r.left, r.top, r.right, r.bottom])),
            "circle": pr.shutter.circle.map(|((x, y), r)| json!([x, y, r])),
            "polygon": pr.shutter.polygon.as_ref().map(|p| p.iter().map(|&(x, y)| json!([x, y])).collect::<Vec<_>>()),
            "value": match pr.shutter.color {
                ShutterColor::Grey(v) => json!({ "grey": v }),
                ShutterColor::Lab(lab) => json!({ "lab": lab }),
            },
        },
        "displayed_areas": pr.displayed_areas.iter().map(|a| {
            let (mode, magnification) = match a.value.size_mode {
                SizeMode::ScaleToFit => ("SCALE TO FIT", None),
                SizeMode::TrueSize { .. } => ("TRUE SIZE", None),
                SizeMode::Magnify(m) => ("MAGNIFY", Some(m)),
            };
            json!({
                "images": a.images.iter().map(|i| i.sop_uid.clone()).collect::<Vec<_>>(),
                "top_left": [a.value.top_left.0, a.value.top_left.1],
                "bottom_right": [a.value.bottom_right.0, a.value.bottom_right.1],
                "size_mode": mode,
                "magnification": magnification,
                "pixel_aspect": a.value.pixel_aspect,
            })
        }).collect::<Vec<_>>(),
        "rotation": pr.spatial.rotation,
        "flip": pr.spatial.flip,
        "layers": pr.layers.iter().map(|l| {
            json!({ "name": l.name, "order": l.order, "description": l.description, "colour": l.colour })
        }).collect::<Vec<_>>(),
        "overlays": pr.overlays.iter().map(|o| {
            json!({ "group": o.group, "rows": o.rows, "cols": o.cols, "layer": o.layer })
        }).collect::<Vec<_>>(),
        "images": images,
    })))
}

fn main() {
    let mut out = Map::new();
    for path in std::env::args().skip(1) {
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
        let name = std::path::Path::new(&path)
            .file_name()
            .map_or(path.clone(), |n| n.to_string_lossy().into_owned());
        match dump(&bytes) {
            Ok(Some(value)) => out.insert(name, value),
            Ok(None) => continue,
            Err(e) => out.insert(name, json!({ "error": e })),
        };
    }
    println!("{}", Value::Object(out));
}
