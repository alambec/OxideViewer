//! Prints what the core reads from an RT Structure Set and the images it
//! refers to, as JSON, for the independent check
//! (`scripts/highdicom/check_rtstruct.py`, `scripts/check-highdicom.sh --rtstruct`):
//! `cargo run -p oxideviewer-core --example rtstruct_dump -- <file.dcm>...`
//! (one RTSTRUCT and its axial images; other files are skipped) prints
//! `{ rois: [{ number, name, type, color, status, planes: [{ z, area_mm2 }],
//! sagittal: [{ x, polygons, area_mm2 }] }] }`, the sagittal sections being
//! cut at `SAGITTAL_X` through the image volume. With an RTSTRUCT alone, prints
//! its references and, per structure, its contours, planes, points and lines.

use dicom_dictionary_std::tags;
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::rtstruct::{
    GeometryReference, RTSTRUCT_SOP_CLASS, RtStruct, StructureGeometry, decode_rtstruct, section,
    section_area_mm2,
};
use serde_json::{Value, json};

/// Sagittal planes of the check (mm).
const SAGITTAL_X: [f64; 2] = [0.0, -70.0];

struct Image {
    position: Vec3,
    row: Vec3,
    col: Vec3,
    spacing: (f64, f64),
    size: (u32, u32),
    frame: String,
}

fn floats(obj: &dicom_object::InMemDicomObject, tag: dicom_core::Tag) -> Vec<f64> {
    obj.element(tag)
        .ok()
        .and_then(|e| e.to_multi_float64().ok())
        .unwrap_or_default()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut rt: Option<RtStruct> = None;
    let mut images = Vec::new();
    for path in std::env::args().skip(1) {
        let bytes = std::fs::read(&path)?;
        let obj = dicom_object::from_reader(&bytes[128..])?;
        let class = obj
            .element(tags::SOP_CLASS_UID)?
            .to_str()?
            .trim_end_matches('\0')
            .to_string();
        if class == RTSTRUCT_SOP_CLASS {
            rt = Some(decode_rtstruct(&bytes)?);
            continue;
        }
        let (position, orientation, spacing) = (
            floats(&obj, tags::IMAGE_POSITION_PATIENT),
            floats(&obj, tags::IMAGE_ORIENTATION_PATIENT),
            floats(&obj, tags::PIXEL_SPACING),
        );
        let (Some(position), &[r0, r1, r2, c0, c1, c2], &[sr, sc]) =
            (Vec3::from_slice(&position), &orientation[..], &spacing[..])
        else {
            continue;
        };
        let rows = obj.element(tags::ROWS)?.to_int::<u32>()?;
        let cols = obj.element(tags::COLUMNS)?.to_int::<u32>()?;
        images.push(Image {
            position,
            row: Vec3::new(r0, r1, r2),
            col: Vec3::new(c0, c1, c2),
            spacing: (sr, sc),
            size: (cols, rows),
            frame: obj
                .element(tags::FRAME_OF_REFERENCE_UID)
                .ok()
                .and_then(|e| e.to_str().ok())
                .map(|s| s.trim_end_matches('\0').to_string())
                .unwrap_or_default(),
        });
    }
    let rt = rt.ok_or("no RTSTRUCT among the files")?;
    // Without images: the structures alone, no sagittal section.
    let Some(first) = images.first() else {
        let geometry = StructureGeometry::build(&rt, &GeometryReference::default());
        let rois: Vec<Value> = rt
            .rois
            .iter()
            .zip(&geometry.rois)
            .map(|(roi, g)| {
                json!({
                    "number": roi.number,
                    "name": roi.name,
                    "type": roi.interpreted_type,
                    "color": g.color,
                    "status": g.status.key(),
                    "contours": roi.contours.len(),
                    "planes": g.planes.len(),
                    "points": g.points.len(),
                    "lines": g.lines.len(),
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "label": rt.label,
                "frames_of_reference": rt.frame_of_reference_uids,
                "referenced_series": rt.referenced_series,
                "referenced_instances": rt.referenced_instances.len(),
                "notices": rt.notices.iter().chain(&geometry.notices).map(|n| n.message()).collect::<Vec<_>>(),
                "rois": rois,
            }))?
        );
        return Ok(());
    };
    let normal = first.row.cross(first.col).normalized();
    images.sort_by(|a, b| a.position.dot(normal).total_cmp(&b.position.dot(normal)));
    let first = &images[0];
    let last = &images[images.len() - 1];
    let spacing = if images.len() > 1 {
        (last.position.dot(normal) - first.position.dot(normal)) / (images.len() - 1) as f64
    } else {
        1.0
    };
    let reference = GeometryReference {
        frame_of_reference_uid: Some(first.frame.clone()),
        normal: Some(normal),
        spacing: Some(spacing),
    };
    let geometry = StructureGeometry::build(&rt, &reference);

    // Sagittal planes through the volume: columns along +y, rows going down
    // from the top slice (as the viewer's MPR).
    let sagittal = |x: f64| ImagePlane {
        position: Vec3::new(x, first.position.y, last.position.z),
        row_cosines: Vec3::new(0.0, 1.0, 0.0),
        col_cosines: Vec3::new(0.0, 0.0, -1.0),
        row_spacing: spacing,
        col_spacing: first.spacing.0,
        slice_thickness: None,
    };
    let sagittal_size = (first.size.1, images.len() as u32);

    let rois: Vec<Value> = rt
        .rois
        .iter()
        .zip(&geometry.rois)
        .map(|(roi, g)| {
            let planes: Vec<Value> = g
                .planes
                .iter()
                .map(|p| json!({ "z": p.offset, "area_mm2": p.area_mm2() }))
                .collect();
            let cuts: Vec<Value> = SAGITTAL_X
                .iter()
                .map(|&x| {
                    let plane = sagittal(x);
                    let s = section(g, &plane, sagittal_size);
                    json!({ "x": x, "polygons": s.fill.0.len(), "area_mm2": section_area_mm2(&s, &plane) })
                })
                .collect();
            json!({
                "number": roi.number,
                "name": roi.name,
                "type": roi.interpreted_type,
                "color": g.color,
                "status": g.status.key(),
                "half_thickness": g.planes.first().map(|p| p.half_thickness),
                "planes": planes,
                "sagittal": cuts,
            })
        })
        .collect();
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "label": rt.label,
            "frame_of_reference": first.frame,
            "spacing": spacing,
            "image_extent": {
                "y": [first.position.y - first.spacing.0 / 2.0, first.position.y + (f64::from(first.size.1) - 0.5) * first.spacing.0],
                "z": [first.position.z - spacing / 2.0, last.position.z + spacing / 2.0],
            },
            "rois": rois,
        }))?
    );
    Ok(())
}
