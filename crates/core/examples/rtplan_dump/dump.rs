//! What the core reads and computes of RT Plans, as JSON (`rtplan_dump`, `main.rs`), shared
//! with the seed's test `seed_plan_dump_is_unchanged` (`tools/seed/tests/rtplan_dump.rs`, which
//! includes this file).
//!
//! # Format
//!
//! Units: mm (positions, distances, sizes), mm² (areas), degrees (angles), device pixels
//! (projections, unfloored), MeV per nucleon (ion energies), the beam's meterset unit
//! (`unit`: `MU` / `NP`; ion beams only). Frames: `LPS` = patient coordinates
//! (DICOM, mm); `b` = the beam limiting device system of the beam (IEC 61217 X_b, Y_b, in the
//! isocentre plane); `g` = the gantry system (X_g, Y_g, in the isocentre plane: ion spots).
//! Every vector is `[x, y, z]`, every 2D point `[x, y]`. `null` = absent or not computed.
//!
//! With one RTPLAN among the files, the output is the object `Plan` below; with several, it
//! is `{ plans: [Plan + { series_number }] }`, in Series Number order. The CT is the CT series
//! of the plan's frame of reference with the most images among the files, if any. A file whose
//! SOP Instance UID an earlier file has (copies of a series in two folders) is skipped.
//!
//! ```text
//! Plan = {
//!   plan: { sop, label, frame_of_reference,
//!           private_class?   (the SOP class: only for Varian's Halcyon RT Plan class),
//!           ion_class? }     (the SOP class: only for an RT Ion Plan),
//!   ct: { series, slices, box: { min: LPS, max: LPS } }
//!     | { series, slices (images), refused }   (a CT the core makes no volume of: one or two
//!                                              slices, irregular spacing…; the plan is dumped
//!                                              without it: no axis_box nor reach)
//!     | null,
//!   beams: [Beam] }
//! Beam = {
//!   number, name, radiation, sad (Source-Axis Distance; null for ions),
//!   devices: [{ type (X, Y, ASYMX, ASYMY, MLCX, MLCY, MLCX1, MLCX2), pairs,
//!               boundaries (b, isocentre plane), source_distance }],
//!   issues: [BeamIssue as Rust Debug text],
//!   points: [Point],
//!   fluence_mode?  (Fluence Mode ID of a NON_STANDARD Primary Fluence Mode: "FFF"…),
//!   accessories?   { applicator: Applicator | null, blocks: [Block] }  (when either is given),
//!   electron?      { energy (MeV), field: ElectronField | { refused } }  (electron beams),
//!   ion? }         (ion beams, below)
//! Applicator = { id, type (ApplicatorType key), description,
//!   shape: { kind: "square" | "rectangle" | "circle", size: [x, y] (square: side twice,
//!            circle: diameter twice) } | null, mounting_distance }
//! Block = { number, name, type (APERTURE | SHIELDING | other), divergence (true / false /
//!   null), tray_distance, outline: [b] (as written, isocentre plane) }
//! ElectronField = { rect: [x1, x2, y1, y2] (the applicator's box), area_mm2, vertices,
//!   outlines: [[b]] (applicator ∩ union of APERTURE blocks − SHIELDING blocks; outer rings
//!   counter-clockwise, holes clockwise, first vertex not repeated), applicator: [b] (its
//!   polygon, counter-clockwise; a circle as 64 vertices on it), circle, inserts: [[b]],
//!   shielding: [[b]] }
//! Point = {
//!   index, weight (Cumulative Meterset Weight), gantry, gantry_direction (Debug of
//!   RotationDirection), collimator, couch (patient support), eccentric, table_pitch,
//!   table_roll, isocenter: LPS,            (every attribute resolved by inheritance)
//!   devices: { TYPE: [positions, IEC order 1…N then 2…N, b] | null },
//!   frame: Frame | { refused },
//!   aperture: Aperture | { refused },      (photons: jaws ∩ MLC; refused NotPhoton for
//!                                           electrons and ions)
//!   corners_iso?: [LPS × 4],  corners_2000?: [LPS × 4],  edge_900?: LPS,
//!                                          (with a frame and a field: the field's rect
//!                                           corners counter-clockwise from (x1, y1) in the
//!                                           isocentre plane, the same 2000 mm from the
//!                                           source, the edge through the corner (x2, y2)
//!                                           900 mm from the source; the electron field's
//!                                           rect for an electron beam)
//!   bev?: Bev,                             (with a frame that can be looked from)
//!   axis_box?: [from, to] | null,          (with the CT: distances from the source where
//!                                           the axis crosses the CT's box)
//!   reach? }                               (with the CT: the 3D lines' reach from the source)
//! Frame = { source: LPS, axes: { x, y, z, gantry_x, gantry_y } (LPS unit vectors: X_b, Y_b,
//!   Z_b toward the source, X_g, Y_g), sad, sad_assumed, gantry, collimator, couch (support +
//!   eccentric), assumed_zero: [names],
//!   pitch?, roll?   (table top pitch and roll used, only when one is not 0),
//!   ion_source? }   (ion beams: "Virtual" | "Mean([x, y])" | "Absent")
//! Aperture = { rect: [x1, x2, y1, y2], jaws, area_mm2, vertices, outlines: [[b]],
//!   mlc: { type, pairs, open } | null | [{ type, layer, pairs, open } × 2] (dual layer),
//!   layers?: [{ layer, outlines: [[b]] }] }  (dual layer: each layer alone ∩ the jaws)
//! Bev = { size: [512, 512], half_mm, eye: LPS, target: LPS, rotation: [right, up, toward
//!   the source] (LPS), scale, fit, labels: [top, right, bottom, left],
//!   projections: { isocentre: px, sphere1000: px (the phantom's (50, −30, 90)),
//!                  corners?: [px × 4], edge_900?: px,
//!                  spots?: { layer, positions: [px] } } }
//!   (`Camera3D::beam_eye` with `bev_half_mm` of the field, `ion_bev_half_mm` for an ion
//!   beam; `spots`: an ion beam's point that starts an energy layer, its spots seen by the
//!   camera, in the layer's order)
//! ion = { particle, scan_mode (Debug), virtual_sad: [x, y] | null, unit, meterset (Beam
//!   Meterset), paired, spots (count), envelope: [g] (convex, counter-clockwise),
//!   snouts: [{ id, accessory_code }],
//!   range_shifters: [{ number, id, type, material, description }],
//!   lateral_spreading: [{ number, id, type, description }], range_modulators: [same],
//!   blocks: [{ number, name, type }],
//!   layers: [{ energy, control_points: [first, last], spot_count, meterset, tune_id,
//!              spot_size: [x, y] | null, paintings, snout_position,
//!              range_shifter_settings: [{ number, setting, isocenter_distance,
//!                                         water_equivalent_thickness }],
//!              spots: [[x, y, weight, meterset]] (g) }] }
//! ```

use std::collections::BTreeMap;

use dicom_dictionary_std::tags;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::json::{DicomJson, tag_key};
use oxideviewer_core::rtplan::{
    Accessories, Aperture, ApplicatorShape, Beam, BeamFrame, ControlPoint, ElectronField, IonBeam,
    IonDevice, MlcSummary, PlanClass, RtPlan, aperture, beam_frame, decode_rtplan, electron_field,
    envelope,
};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::{InstanceMeta, sort_instances};
use oxideviewer_core::volume::Volume;
use oxideviewer_core::vrt::beams::{box_interval, field_drawing};
use oxideviewer_core::vrt::{
    Camera3D, bev_half_mm, ion_bev_half_mm, orientation_labels, project_spots,
};
use serde_json::{Map, Value, json};

/// Distance from the source of the far corners (mm).
const FAR_MM: f64 = 2000.0;
/// Distance from the source of the point of the edge through the corner (X2, Y2) (mm): for
/// « AP », (36, −100, 93.25).
const EDGE_MM: f64 = 900.0;
/// Canvas of the beam's-eye views (device pixels).
const BEV_SIZE: (f64, f64) = (512.0, 512.0);
/// Centre of the phantom's 1000 HU sphere (LPS mm).
const SPHERE_1000: Vec3 = Vec3::new(50.0, -30.0, 90.0);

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

fn v3(v: Vec3) -> Value {
    json!([v.x, v.y, v.z])
}

/// The CT of a plan: its series and its volume, or why the core makes none (`Debug` text).
type Ct = (String, usize, Result<Volume, String>);

/// The CT series of the plan's frame of reference with the most images, as a volume of its
/// geometry (voxel values are not read: only the box counts here), or why it makes none.
fn ct_volume(plan: &RtPlan, images: &[InstanceMeta]) -> Option<Ct> {
    let mut series: BTreeMap<String, Vec<InstanceMeta>> = BTreeMap::new();
    for meta in images {
        let same_frame = match &plan.frame_of_reference_uid {
            Some(frame) => meta.frame_of_reference_uid.as_ref() == Some(frame),
            None => true,
        };
        if meta.raw.str(tags::MODALITY).as_deref() == Some("CT") && same_frame {
            series
                .entry(meta.series_uid.clone())
                .or_default()
                .push(meta.clone());
        }
    }
    let (uid, mut instances) = series.into_iter().max_by_key(|(_, i)| i.len())?;
    let count = instances.len();
    sort_instances(&mut instances);
    let stack = ImageStack::from_series(instances);
    let frames: Vec<Vec<f32>> = stack
        .instances
        .iter()
        .map(|m| {
            let pixel = m.pixel.as_ref().expect("CT pixels");
            vec![0.0; usize::from(pixel.columns) * usize::from(pixel.rows)]
        })
        .collect();
    let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
    let volume = Volume::from_stack(&stack, &refs, 1 << 30).map_err(|why| format!("{why:?}"));
    Some((uid, count, volume))
}

fn frame_json(f: &BeamFrame) -> Value {
    let mut out = json!({
        "source": v3(f.source),
        "axes": {
            "x": v3(f.axes.x),
            "y": v3(f.axes.y),
            "z": v3(f.axes.z),
            "gantry_x": v3(f.axes.gantry_x),
            "gantry_y": v3(f.axes.gantry_y),
        },
        "sad": f.sad,
        "sad_assumed": f.sad_assumed,
        "gantry": f.gantry,
        "collimator": f.collimator,
        "couch": f.couch,
        "assumed_zero": f.assumed_zero,
    });
    if f.pitch != 0.0 || f.roll != 0.0 {
        out["pitch"] = json!(f.pitch);
        out["roll"] = json!(f.roll);
    }
    if let Some(source) = f.ion_source {
        out["ion_source"] = json!(format!("{source:?}"));
    }
    out
}

fn ion_devices_json(devices: &[IonDevice]) -> Value {
    devices
        .iter()
        .map(|d| {
            json!({
                "number": d.number,
                "id": d.id,
                "type": d.kind,
                "description": d.description,
            })
        })
        .collect()
}

/// What an ion beam says beyond the common beam.
fn ion_json(ion: &IonBeam) -> Value {
    json!({
        "particle": format!("{:?}", ion.particle),
        "scan_mode": format!("{:?}", ion.scan_mode),
        "virtual_sad": ion.virtual_sad,
        "unit": ion.dosimeter_unit.unit(),
        "meterset": ion.meterset,
        "paired": ion.paired,
        "spots": ion.spot_count(),
        "envelope": envelope(ion),
        "snouts": ion.snouts.iter().map(|s| json!({
            "id": s.id,
            "accessory_code": s.accessory_code,
        })).collect::<Vec<_>>(),
        "range_shifters": ion.range_shifters.iter().map(|r| json!({
            "number": r.number,
            "id": r.id,
            "type": r.kind,
            "material": r.material,
            "description": r.description,
        })).collect::<Vec<_>>(),
        "lateral_spreading": ion_devices_json(&ion.lateral_spreading),
        "range_modulators": ion_devices_json(&ion.range_modulators),
        "blocks": ion.blocks.iter().map(|b| json!({
            "number": b.number,
            "name": b.name,
            "type": b.kind.key(),
        })).collect::<Vec<_>>(),
        "layers": ion.layers.iter().map(|l| json!({
            "energy": l.energy_mev,
            "control_points": l.control_points,
            "spot_count": l.spot_count,
            "meterset": l.meterset,
            "tune_id": l.tune_id.as_deref(),
            "spot_size": l.spot_size,
            "paintings": l.paintings,
            "snout_position": l.snout_position,
            "range_shifter_settings": l.range_shifter_settings.iter().map(|s| json!({
                "number": s.number,
                "setting": s.setting,
                "isocenter_distance": s.isocenter_distance,
                "water_equivalent_thickness": s.water_equivalent_thickness,
            })).collect::<Vec<_>>(),
            "spots": l.spots.iter().map(|s| json!([s.x, s.y, s.weight, s.meterset])).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// The applicator and blocks of a beam, `None` without either.
fn accessories_json(a: &Accessories) -> Option<Value> {
    if a.applicator.is_none() && a.blocks.is_empty() {
        return None;
    }
    let applicator = a.applicator.as_ref().map(|ap| {
        let shape = ap.shape.map(|s| match s {
            ApplicatorShape::Square(side) => json!({ "kind": "square", "size": [side, side] }),
            ApplicatorShape::Rectangle(x, y) => json!({ "kind": "rectangle", "size": [x, y] }),
            ApplicatorShape::Circle(d) => json!({ "kind": "circle", "size": [d, d] }),
        });
        json!({
            "id": ap.id,
            "type": ap.kind.key(),
            "description": ap.description,
            "shape": shape,
            "mounting_distance": ap.mounting_distance,
        })
    });
    let blocks: Vec<Value> = a
        .blocks
        .iter()
        .map(|b| {
            json!({
                "number": b.number,
                "name": b.name,
                "type": b.kind.key(),
                "divergence": b.divergence,
                "tray_distance": b.tray_distance,
                "outline": b.outline,
            })
        })
        .collect();
    Some(json!({ "applicator": applicator, "blocks": blocks }))
}

fn electron_json(field: &ElectronField) -> Value {
    let a = &field.aperture;
    json!({
        "rect": a.rect,
        "area_mm2": a.area_mm2,
        "vertices": a.outlines.iter().map(Vec::len).sum::<usize>(),
        "outlines": a.outlines,
        "applicator": field.applicator,
        "circle": field.circle,
        "inserts": field.inserts,
        "shielding": field.shielding,
    })
}

fn aperture_json(a: &Aperture) -> Value {
    let mut out = json!({
        "rect": a.rect,
        "jaws": a.jaws,
        "area_mm2": a.area_mm2,
        "vertices": a.outlines.iter().map(Vec::len).sum::<usize>(),
        "outlines": a.outlines,
        "mlc": mlc_json(&a.mlc),
    });
    if !a.layers.is_empty() {
        out["layers"] = a
            .layers
            .iter()
            .map(|l| json!({ "layer": l.layer, "outlines": l.outlines }))
            .collect();
    }
    out
}

/// The MLC of an aperture: its summary (`null` without one), an array of both layers'.
fn mlc_json(mlc: &[MlcSummary]) -> Value {
    let one = |m: &MlcSummary| {
        let mut v = json!({
            "type": m.kind.key(),
            "pairs": m.pairs,
            "open": m.open,
        });
        if let Some(layer) = m.layer {
            v["layer"] = json!(layer);
        }
        v
    };
    match mlc {
        [] => Value::Null,
        [m] => one(m),
        layers => layers.iter().map(one).collect(),
    }
}

/// The beam's-eye camera of `f` on `BEV_SIZE` and the device pixel positions of the seed
/// table's points in it, and of the spots of the energy layer of an ion beam that starts at
/// this point.
fn bev_json(
    f: &BeamFrame,
    half: f64,
    corners: Option<&(Vec<Vec3>, Vec3)>,
    ion: Option<&IonBeam>,
) -> Value {
    let camera = Camera3D::beam_eye(f, half, BEV_SIZE);
    let px = |p: Vec3| {
        let (x, y, _) = camera.project(p, BEV_SIZE);
        json!([x, y])
    };
    let mut projections = Map::new();
    projections.insert("isocentre".into(), px(f.isocenter));
    projections.insert("sphere1000".into(), px(SPHERE_1000));
    if let Some((corners, edge)) = corners {
        projections.insert("corners".into(), corners.iter().map(|&c| px(c)).collect());
        projections.insert("edge_900".into(), px(*edge));
    }
    if let Some((k, layer)) = ion.and_then(|ion| {
        ion.layers
            .iter()
            .enumerate()
            .find(|(_, l)| l.control_points[0] == f.point)
    }) {
        let positions: Vec<Value> = project_spots(&camera, f, layer, BEV_SIZE)
            .into_iter()
            .map(|(x, y)| json!([x, y]))
            .collect();
        projections.insert(
            "spots".into(),
            json!({ "layer": k, "positions": positions }),
        );
    }
    json!({
        "size": [BEV_SIZE.0, BEV_SIZE.1],
        "half_mm": half,
        "eye": camera.eye.map(v3),
        "target": v3(camera.target),
        "rotation": camera.rotation.map(v3),
        "scale": camera.scale,
        "fit": camera.fit,
        "labels": orientation_labels(&camera),
        "projections": projections,
    })
}

/// Everything of one control point.
fn point_json(
    plan: &RtPlan,
    beam: &Beam,
    cp: &ControlPoint,
    electron: Option<&ElectronField>,
    ct: Option<&Volume>,
) -> Value {
    let mut out = Map::new();
    out.insert("index".into(), json!(cp.index));
    out.insert("weight".into(), json!(cp.weight));
    out.insert("gantry".into(), json!(cp.gantry));
    out.insert(
        "gantry_direction".into(),
        json!(format!("{:?}", cp.gantry_direction)),
    );
    out.insert("collimator".into(), json!(cp.collimator));
    out.insert("couch".into(), json!(cp.couch));
    out.insert("eccentric".into(), json!(cp.eccentric));
    out.insert("table_pitch".into(), json!(cp.table_pitch));
    out.insert("table_roll".into(), json!(cp.table_roll));
    out.insert("isocenter".into(), json!(cp.isocenter.map(v3)));
    let devices: Map<String, Value> = cp
        .devices
        .iter()
        .map(|d| (d.kind.key().to_owned(), json!(d.positions.as_deref())))
        .collect();
    out.insert("devices".into(), Value::Object(devices));
    let frame = beam_frame(plan, beam, cp.index);
    let photons = aperture(beam, cp.index);
    out.insert(
        "frame".into(),
        match &frame {
            Ok(f) => frame_json(f),
            Err(why) => json!({ "refused": format!("{why:?}") }),
        },
    );
    out.insert(
        "aperture".into(),
        match &photons {
            Ok(a) => aperture_json(a),
            Err(why) => json!({ "refused": format!("{why:?}") }),
        },
    );
    // What shapes the field: the photon aperture, else an electron beam's field.
    let field = photons.as_ref().ok().or(electron.map(|e| &e.aperture));
    // The corners of the field's rectangle and the point of the edge through (X2, Y2).
    let corners = match (&frame, field) {
        (Ok(f), Some(a)) => {
            let [x1, x2, y1, y2] = a.rect;
            let corners: Vec<Vec3> = [(x1, y1), (x2, y1), (x2, y2), (x1, y2)]
                .into_iter()
                .map(|(x, y)| f.isocenter + f.axes.x.scale(x) + f.axes.y.scale(y))
                .collect();
            let edge = f.source + (corners[2] - f.source).scale(EDGE_MM / f.sad);
            out.insert(
                "corners_iso".into(),
                corners.iter().copied().map(v3).collect(),
            );
            out.insert(
                "corners_2000".into(),
                corners
                    .iter()
                    .map(|&c| v3(f.source + (c - f.source).scale(FAR_MM / f.sad)))
                    .collect(),
            );
            out.insert("edge_900".into(), v3(edge));
            Some((corners, edge))
        }
        _ => None,
    };
    if let Ok(f) = &frame
        && f.has_beam_eye()
    {
        let half = match &beam.ion_beam {
            Some(ion) => ion_bev_half_mm(ion),
            None => bev_half_mm(f, field),
        };
        out.insert(
            "bev".into(),
            bev_json(f, half, corners.as_ref(), beam.ion_beam.as_ref()),
        );
    }
    if let (Ok(f), Some(volume)) = (&frame, ct) {
        let crossing = box_interval(volume, f.source, -f.axes.z);
        out.insert("axis_box".into(), json!(crossing.map(|(a, b)| [a, b])));
        // The reach is the axis's: the same whatever the field.
        let drawing = field_drawing(f, photons.as_ref().ok(), volume);
        out.insert("reach".into(), json!(drawing.reach_mm));
    }
    Value::Object(out)
}

fn beam_json(plan: &RtPlan, b: &Beam, ct: Option<&Volume>) -> Value {
    let electron = b
        .radiation
        .trim()
        .eq_ignore_ascii_case("ELECTRON")
        .then(|| electron_field(b))
        .filter(|_| !b.ion);
    let field = electron.as_ref().and_then(|e| e.as_ref().ok());
    let mut beam = json!({
        "number": b.number,
        "name": b.name,
        "radiation": b.radiation,
        "sad": b.source_axis_distance,
        "devices": b.devices.iter().map(|d| json!({
            "type": d.kind.key(),
            "pairs": d.pairs,
            "boundaries": d.boundaries,
            "source_distance": d.source_distance,
        })).collect::<Vec<_>>(),
        "issues": b.issues.iter().map(|i| format!("{i:?}")).collect::<Vec<_>>(),
        "points": b.points.iter().map(|cp| point_json(plan, b, cp, field, ct)).collect::<Vec<_>>(),
    });
    if let Some(id) = &b.fluence_mode {
        beam["fluence_mode"] = json!(id);
    }
    if let Some(accessories) = accessories_json(&b.accessories) {
        beam["accessories"] = accessories;
    }
    if let Some(electron) = &electron {
        beam["electron"] = json!({
            "energy": b.energy,
            "field": match electron {
                Ok(e) => electron_json(e),
                Err(why) => json!({ "refused": format!("{why:?}") }),
            },
        });
    }
    if let Some(ion) = &b.ion_beam {
        beam["ion"] = ion_json(ion);
    }
    beam
}

fn plan_json(plan: &RtPlan, images: &[InstanceMeta]) -> Value {
    let ct = ct_volume(plan, images);
    let volume = ct.as_ref().and_then(|(_, _, v)| v.as_ref().ok());
    let beams: Vec<Value> = plan
        .beams
        .iter()
        .map(|b| beam_json(plan, b, volume))
        .collect();
    let ct_json = ct.as_ref().map(|(uid, count, volume)| match volume {
        Ok(volume) => {
            let corners = volume.corners();
            let fold = |pick: fn(f64, f64) -> f64, start: f64| {
                let mut m = [start; 3];
                for c in corners {
                    m = [pick(m[0], c.x), pick(m[1], c.y), pick(m[2], c.z)];
                }
                m
            };
            json!({
                "series": uid,
                "slices": volume.slices,
                "box": {
                    "min": fold(f64::min, f64::INFINITY),
                    "max": fold(f64::max, f64::NEG_INFINITY),
                },
            })
        }
        Err(why) => json!({ "series": uid, "slices": count, "refused": why }),
    });
    let mut header = json!({
        "sop": plan.sop_uid,
        "label": plan.label,
        "frame_of_reference": plan.frame_of_reference_uid,
    });
    if plan.class.is_private() {
        header["private_class"] = json!(plan.class.uid());
    }
    if plan.class == PlanClass::RtIonPlan {
        header["ion_class"] = json!(plan.class.uid());
    }
    json!({
        "plan": header,
        "ct": ct_json,
        "beams": beams,
    })
}

/// The dump of the RTPLANs among `files` (Part 10 bytes; other files are read as images, or
/// skipped), with the CT images among them (module documentation).
pub fn dump(files: &[Vec<u8>]) -> Result<Value, Box<dyn std::error::Error>> {
    let mut plans: Vec<(Option<i64>, RtPlan)> = Vec::new();
    let mut images = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for bytes in files {
        let obj = dicom_object::from_reader(&bytes[128..])?;
        let text = |tag| {
            obj.element(tag)
                .ok()
                .and_then(|e| e.to_str().ok())
                .map(|v| v.trim_end_matches('\0').trim().to_string())
        };
        // The same instance twice (copies of a series in two folders) counts once.
        if let Some(sop) = text(tags::SOP_INSTANCE_UID)
            && !seen.insert(sop)
        {
            continue;
        }
        let class = text(tags::SOP_CLASS_UID).unwrap_or_default();
        if PlanClass::from_uid(&class).is_some() {
            let series = text(tags::SERIES_NUMBER).and_then(|v| v.parse().ok());
            plans.push((series, decode_rtplan(bytes)?));
            continue;
        }
        if let Ok(meta) = InstanceMeta::from_json(&DicomJson::from_value(to_json(&obj))?)
            && meta.pixel.is_some()
        {
            images.push(meta);
        }
    }
    match plans.len() {
        0 => Err("no RTPLAN among the files".into()),
        1 => Ok(plan_json(&plans[0].1, &images)),
        _ => {
            plans.sort_by(|a, b| (a.0, &a.1.sop_uid).cmp(&(b.0, &b.1.sop_uid)));
            let mut out = Vec::new();
            for (series, plan) in &plans {
                let mut one = plan_json(plan, &images);
                one["series_number"] = json!(series);
                out.push(one);
            }
            Ok(json!({ "plans": out }))
        }
    }
}
