//! Refines the seeded « Segmentation automatique » as the viewer does and writes what an independent
//! reader should find (BF-30, `scripts/highdicom/check_derived_seg.py`,
//! `scripts/check-highdicom.sh --derived-seg`):
//! `cargo run -p oxideviewer-core --example derived_seg -- --out <dir> <file.dcm>...` takes the CT slices
//! and the automatic SEG of `oxideviewer-seed --with-auto-seg --no-stow --out` (other files are skipped)
//! and writes `<dir>/source.dcm` (the SEG as read), `<dir>/derived.dcm` (the refined SEG, as the
//! viewer exports it) and `<dir>/expected.json`.
//!
//! The scenario, fixed: the island of the lung is removed (islands under 500 mm³) and its cavity filled
//! (per slice); the liver is shrunk by 2 mm then grown by 2 mm, which takes the leak away, and a brush
//! stroke of an ellipse of 5 × 3 pixels is painted on its largest slice at its right end. The kidney is
//! not touched. A smoothing of 2 mm of the source's liver is also recorded (`smoothing`), not applied
//! to the derived SEG. The UIDs the encoder generates and the dates are fixed, so that two runs on the
//! same files write the same bytes.
//!
//! What `expected.json` says comes from the core's own results (volumes, deltas, Dice, algorithms):
//! the check recomputes the morphology with scipy and numpy from the source SEG alone.

use dicom_dictionary_std::{tags, uids};
use oxideviewer_core::json::{DicomJson, tag_key};
use oxideviewer_core::seg::compare::compare;
use oxideviewer_core::seg::derive::{derive_layers, export_segments, modified_segments};
use oxideviewer_core::seg::morph::apply;
use oxideviewer_core::seg::paint::paint_ellipse;
use oxideviewer_core::seg::{
    DeriveRequest, GridSpacing, HALF_FRACTION, HoleMode, Labelmap, MorphOp, MorphRules,
    PaintContext, PaintMode, SegExportOptions, SourceSegRef, decode_seg_layers, encode_seg,
    voxel_volumes,
};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::{InstanceMeta, sort_instances};
use serde_json::{Map, Value, json};

/// Islands of the lung under this volume are removed.
const ISLAND_MM3: f64 = 500.0;
/// Margin of the liver, and radius of the probe smoothing.
const MARGIN_MM: f64 = 2.0;
/// The brush stroke: radii in pixels, and how far right of the liver's end its centre is.
const STROKE_RADII: (f64, f64) = (5.0, 3.0);
const STROKE_OFFSET: f64 = 3.0;
const CONTENT_DATE: &str = "20261207";
const CONTENT_TIME: &str = "101500";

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

fn text(obj: &dicom_object::InMemDicomObject, tag: dicom_core::Tag) -> String {
    obj.element(tag)
        .ok()
        .and_then(|e| e.to_str().ok())
        .map(|s| s.trim_end_matches('\0').trim().to_string())
        .unwrap_or_default()
}

fn volume(v: oxideviewer_core::seg::Volume) -> Value {
    json!({ "voxels": v.voxels, "mm3": v.mm3 })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = None;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--out" {
            out = args.next();
        } else {
            files.push(arg);
        }
    }
    let out = out.ok_or("usage: derived_seg --out <dir> <file.dcm>...")?;
    let prefix = std::env::var_os("OXIDEVIEWER_UID_PREFIX");
    let prefix = prefix.as_ref().map(|p| p.to_string_lossy());
    oxideviewer_core::uid::set_configured_uid_root(prefix.as_deref())?;
    oxideviewer_core::uid::set_reproducible(Some(1));

    let mut images: Vec<InstanceMeta> = Vec::new();
    let mut source = None;
    for path in files {
        let bytes = std::fs::read(&path)?;
        let obj = dicom_object::from_reader(&bytes[128..])?;
        if text(&obj, tags::SOP_CLASS_UID) == uids::SEGMENTATION_STORAGE {
            source = Some((obj, bytes));
        } else if text(&obj, tags::MODALITY) == "CT" {
            images.push(InstanceMeta::from_json(&DicomJson::from_value(to_json(
                &obj,
            ))?)?);
        }
    }
    let (source_obj, source_bytes) = source.ok_or("no SEG among the files")?;
    sort_instances(&mut images);
    let stack = ImageStack::from_series(images);
    let source_ref = SourceSegRef {
        series_uid: text(&source_obj, tags::SERIES_INSTANCE_UID),
        sop_class_uid: text(&source_obj, tags::SOP_CLASS_UID),
        sop_instance_uid: text(&source_obj, tags::SOP_INSTANCE_UID),
    };
    let source_description = text(&source_obj, tags::SERIES_DESCRIPTION);

    let decoded = decode_seg_layers(&source_bytes, &stack)?;
    let source_layers: Vec<_> = decoded.layers.iter().map(|l| l.as_ref()).collect();
    let mut layers = derive_layers(
        &source_layers,
        DeriveRequest {
            source: source_ref.clone(),
            selection: decoded
                .layers
                .iter()
                .flat_map(|l| l.segments.iter().map(|s| s.number))
                .collect(),
            threshold: HALF_FRACTION,
        },
    )?;
    assert_eq!(layers.len(), 1, "the automatic SEG has no overlap");
    let mut layer = layers.remove(0);
    let derived_number = |source_number: u8| {
        layer
            .derivation
            .segments
            .iter()
            .find(|d| d.source_number == source_number)
            .map(|d| d.number)
            .expect("every segment is derived")
    };
    let (liver, lung) = (derived_number(1), derived_number(2));

    let planes: Vec<_> = (0..stack.len()).map(|k| stack.plane(k)).collect();
    let spacing = GridSpacing::from_planes(&planes);
    let locked = [false; 256];
    let rules = |active: u8| MorphRules::new(active, &locked, false);

    // The probe smoothing, on a copy of the source's liver (source numbering).
    let mut probe = decoded.layers[0].map.clone();
    let smoothing = apply(
        &mut probe,
        &spacing,
        &rules(1),
        &MorphOp::Smooth { mm: MARGIN_MM },
    )
    .map_err(|e| format!("smoothing: {e:?}"))?;

    let mut operations = Vec::new();
    let mut run = |name: &str, active: u8, op: MorphOp, map: &mut Labelmap| {
        let outcome =
            apply(map, &spacing, &rules(active), &op).map_err(|e| format!("{name}: {e:?}"))?;
        let summary = outcome.summary;
        operations.push(json!({
            "op": name,
            "segment": active,
            "added": volume(summary.added),
            "removed": volume(summary.removed),
            "regions": summary.regions,
        }));
        Ok::<_, String>(())
    };
    run(
        "remove_islands_under",
        lung,
        MorphOp::RemoveIslandsUnder { mm3: ISLAND_MM3 },
        &mut layer.map,
    )?;
    run(
        "fill_holes_per_slice",
        lung,
        MorphOp::FillHoles(HoleMode::PerSlice),
        &mut layer.map,
    )?;
    run(
        "shrink",
        liver,
        MorphOp::Shrink { mm: MARGIN_MM },
        &mut layer.map,
    )?;
    run(
        "grow",
        liver,
        MorphOp::Grow { mm: MARGIN_MM },
        &mut layer.map,
    )?;

    // The brush stroke: the liver's largest slice, its fullest row, right of its end.
    let map = &mut layer.map;
    let slice = (0..map.slices)
        .max_by_key(|&k| map.slice(k).iter().filter(|&&v| v == liver).count())
        .expect("a segmentation has slices");
    let (row, last_col) = (0..map.rows)
        .map(|r| {
            let cols: Vec<usize> = (0..map.cols)
                .filter(|&c| map.get(c, r, slice) == liver)
                .collect();
            (r, cols)
        })
        .max_by_key(|(_, cols)| cols.len())
        .map(|(r, cols)| (r, *cols.last().expect("the fullest row has voxels")))
        .expect("a slice has rows");
    let centre = (last_col as f64 + STROKE_OFFSET, row as f64 + 0.5);
    let context = PaintContext {
        active: liver,
        locked: &locked,
        threshold: None,
        values: None,
    };
    let painted = paint_ellipse(map, slice, centre, STROKE_RADII, PaintMode::Paint, &context);
    assert!(painted > 0, "the stroke paints something");

    let volumes = voxel_volumes(&planes);
    let deltas = compare(&layer.derivation, &source_layers, &layer.map, &volumes)?;
    let modified = modified_segments(&layer.derivation, &layer.map);
    let exported = export_segments(&layer.segments, &layer.derivation, &modified);
    let options = SegExportOptions {
        series_description: format!("{source_description} (affinée)"),
        series_number: 27,
        content_label: "AUTOSEG".into(),
        creator: Some("Lecteur^Test".into()),
        content_date: CONTENT_DATE.into(),
        content_time: CONTENT_TIME.into(),
        content_description: Some(format!("Affinage de « {source_description} »")),
        source_seg: Some(source_ref.clone()),
        ..SegExportOptions::default()
    };
    let derived = encode_seg(&layer.map, &exported, &stack, &options)?;

    let mut segments = Vec::new();
    for s in &exported {
        let delta = deltas[&s.number];
        let source_number = layer
            .derivation
            .segment(s.number)
            .expect("derived")
            .source_number;
        segments.push(json!({
            "number": s.number,
            "source_number": source_number,
            "label": s.label,
            "source": volume(delta.source),
            "current": volume(delta.current),
            "added": volume(delta.added),
            "removed": volume(delta.removed),
            "dice": delta.dice(),
            "modified": modified.contains(&s.number),
            "algorithm": s.algorithm.as_dicom(),
            "algorithm_name": s.algorithm_name,
            "tracking_id": s.tracking.as_ref().map(|t| t.id.clone()),
            "tracking_uid": s.tracking.as_ref().map(|t| t.uid.clone()),
        }));
    }
    let expected = json!({
        "scenario": {
            "island_mm3": ISLAND_MM3,
            "margin_mm": MARGIN_MM,
            "stroke": {
                "segment": liver,
                "slice": slice,
                "z": planes[slice].as_ref().map(|p| p.position.z),
                "centre": [centre.0, centre.1],
                "radii": [STROKE_RADII.0, STROKE_RADII.1],
                "painted": painted,
            },
            "lung": lung,
            "liver": liver,
            "operations": operations,
        },
        "smoothing": {
            "segment": 1,
            "mm": MARGIN_MM,
            "voxels_after": probe.count(1),
            "added": volume(smoothing.summary.added),
            "removed": volume(smoothing.summary.removed),
        },
        "segments": segments,
        "series_description": options.series_description,
        "content_description": options.content_description,
        "source": {
            "series_uid": source_ref.series_uid,
            "sop_class_uid": source_ref.sop_class_uid,
            "sop_instance_uid": source_ref.sop_instance_uid,
            "series_description": source_description,
        },
    });
    std::fs::create_dir_all(&out)?;
    std::fs::write(format!("{out}/source.dcm"), &source_bytes)?;
    std::fs::write(format!("{out}/derived.dcm"), &derived.part10)?;
    std::fs::write(
        format!("{out}/expected.json"),
        serde_json::to_string_pretty(&expected)? + "\n",
    )?;
    println!(
        "wrote {out}/source.dcm, derived.dcm, expected.json ({} segments, stroke of {painted} voxels on slice {slice})",
        segments.len()
    );
    Ok(())
}
