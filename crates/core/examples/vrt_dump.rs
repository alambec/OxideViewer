//! Prints what the reference ray caster draws of a seeded CT phantom, as JSON, for the 3D
//! view's end-to-end checks (`e2e/tests/support/vrt-expected.mjs`):
//! `cargo run -p oxideviewer-core --example vrt_dump -- <dir>` reads the `.dcm` files of
//! `<dir>` (`oxideviewer-seed --no-stow --out <dir>`), keeps the CT series with the most
//! images and prints, for the default anterior view of 512 × 512 device pixels and each
//! preset (0.5 mm steps, jitter on, opacity × 1, no shift, LUT of 4096 entries),
//! `raycast_pixel` at the projections of `POINTS`, its range over the 5 × 5 pixels around
//! (`spread`) and the `pick` of the 1000 HU sphere's projection, plus the cropped renders of
//! the seed table.
//!
//! With `--pet` (`oxideviewer-seed --no-stow --with-pt --out <dir>`), it also reads the PET
//! series (modality PT) of the folder, builds the core-side equivalent of the viewer's
//! `PetVolume` (its `Volume`, `PetScale::of(&PetInfo)`, window `fusion::default_window`: 0–5 SUV)
//! and prints under `pet`, for the « MIP » and « Volume » overlays on « Os » (hot iron, opacity
//! 0.5, threshold 2.5 SUV, density `OVERLAY_DENSITY`), the pixels and picks of the fused 3D's
//! seed table (`e2e/tests/support/vrt-expected.mjs`, `PET_EXPECTED`).
//!
//! With `--rt` (`oxideviewer-seed --no-stow --with-rtstruct --with-rtdose --with-seg-types --out
//! <dir>`), it also reads the RTSTRUCT, SEG, RTDOSE and RTPLAN files of the folder, builds the
//! surfaces' masks as the viewer does (`native_grid`, `plan_masks`, `RoiRaster` on the closed
//! structures drawn on the CT, `seg_coverage_slice` on the layers of `decode_seg_layers`; objects
//! in the viewer's order: segments, then structures, `EXTERNAL` last; 40 % per traversal, 10 % for
//! `EXTERNAL`) and the dose with its reference (`choose_instance`, `decode_rtplan`,
//! `reference_dose`), and prints under `rt` and `dose` every row of the seed table of the plan
//! « vrt-rt-seg-dose » (`e2e/tests/support/vrt-expected.mjs`, `RT_EXPECTED`, `DOSE_EXPECTED`):
//! native boxes, mask grids, pixels and picks (point, `ct` / `overlay` / `surface` and the
//! object's name) with the CT transparent (« Os » at opacity × 0) or in « Os », the dose in
//! « Isosurfaces » (opacity 0.5: 0.25 per shell) of the standard levels or in wash.
//!
//! With `--plan` (`oxideviewer-seed --no-stow --with-rtdose --with-rtstruct --out <dir>`), it
//! also reads the RTPLAN of the folder and prints under `plan` the pixel rows of the seed table of
//! the plan « vrt-rtplan » (`e2e/tests/support/vrt-expected.mjs`, `PLAN_EXPECTED`): « Os » and
//! « DRR » in the anterior view and in the beam's-eye view of « AP » (`Camera3D::beam_eye` at
//! `bev_half_mm`, from the source (0, −1000, 64)), pixels and picks, each DRR pixel with its path
//! length (mm of water, read back through narrow windows: ± 0.01 mm); and it checks that the image
//! of the volume in the beam's-eye view of « Arc » at its point 18 (gantry 0) is that of « AP »,
//! byte for byte, in « Os » and « DRR » (it exits with an error otherwise). That plan is the one of
//! series 9 when the folder holds several. On a folder that also holds the plans of
//! `--with-rt-plans` (series 22 to 25), it prints under `extendedPlans` what the 3D and the
//! beam's-eye views draw of them (`extended_plans_table`, `EXTENDED_PLANS_EXPECTED`).
//!
//! With `--mr` (`oxideviewer-seed --no-stow --with-mr --out <dir>`), it also reads the MR series
//! (modality MR) of the folder with the most images, builds its volume as for the CT, computes its
//! reference intensity `H` (`reference_intensity` of the volume's values) and prints under `mr`:
//! `reference` (`H`), then for each MR preset (`presets_for(Modality3d::Mr)`, scaled as the viewer
//! does: `preset.scaled(H)`, then `RenderParams::for_preset`) in the anterior view of 256 × 256
//! device pixels, 0.5 mm steps, jitter off, opacity × 1, no shift, the pixels of the rays of
//! `MR_POINTS` and the `pick` under the projection of the central one, (0, ·, 64)
//! (`e2e/tests/support/vrt-expected.mjs`, `MR_EXPECTED`).

use std::collections::{BTreeMap, HashMap};

use dicom_dictionary_std::tags;
use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::fusion::default_window;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::image::{VoiFunction, VoiWindow, decode_native, frame_byte_len};
use oxideviewer_core::isodose::{PRESET_STANDARD, isodose_color};
use oxideviewer_core::json::{DicomJson, tag_key};
use oxideviewer_core::pet::{PetInfo, PetScale};
use oxideviewer_core::rtdose::{DEFAULT_WINDOW_PCT, DoseInfo, choose_instance, dose_window};
use oxideviewer_core::rtplan::{
    PlanUnavailable, RtPlan, aperture, beam_frame, decode_rtplan, reference_dose,
};
use oxideviewer_core::rtstruct::{
    GeometryReference, RoiGeometry, RoiStatus, StructureGeometry, decode_rtstruct,
};
use oxideviewer_core::seg::{FULL_FRACTION, HALF_FRACTION, SegLayer, decode_seg_layers};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::{InstanceMeta, sort_instances};
use oxideviewer_core::volume::{Volume, VolumeBuilder};
use oxideviewer_core::vrt::mask::{
    IndexBox, MASK_BUDGET_TEXELS, MASK_CHANNELS, MaskPlan, NativeGrid, RoiRaster, fraction_iso,
    layer_bounds, native_grid, plan_masks, roi_bounds, seg_coverage_slice,
};
use oxideviewer_core::vrt::{
    BINARY_ISO, Camera3D, DEFAULT_SURFACE_OPACITY, EXTERNAL_OPACITY_FACTOR, Hit, IsoLevel,
    LUT_SIZE, MaskVolume, Modality3d, Mode, OVERLAY_DENSITY, Overlay, OverlayParams, OverlayRender,
    RenderParams, Scene, ScenePick, SurfaceObject, Surfaces, VRT_BUDGET_VOXELS, View, bake_lut,
    bev_half_mm, orientation_labels, pick, pick_fused, pick_scene, preset, presets, presets_for,
    raycast_pixel, raycast_pixel_fused, raycast_pixel_scene, reference_intensity,
};
use serde_json::{Map, Value, json};

/// Points of the phantom seen in the anterior view (y does not change the pixel): the
/// 1000 HU sphere, the 300 HU sphere, the −500 HU sphere, the air beside the water cylinder.
const POINTS: [(&str, [f64; 3]); 4] = [
    ("sphere1000", [50.0, 0.0, 90.0]),
    ("sphere300", [0.0, 0.0, 64.0]),
    ("sphereMinus500", [-50.0, 0.0, 40.0]),
    ("air", [120.0, 0.0, 64.0]),
];
const SIZE: (u32, u32) = (512, 512);
const STEP_MM: f32 = 0.5;

/// Points of the fused 3D's seed table in the anterior view: the body's water (SUV 1, beside
/// the −500 HU sphere), lesion B (SUV 4), the 1000 HU sphere (SUV 1), the air, sphere A (SUV 3,
/// the 300 HU sphere).
const PET_POINTS: [(&str, [f64; 3]); 5] = [
    ("water", [-50.0, 0.0, 40.0]),
    ("lesion", [40.0, 0.0, 64.0]),
    ("sphere1000", [50.0, 0.0, 90.0]),
    ("air", [120.0, 0.0, 64.0]),
    ("sphereA", [0.0, 0.0, 64.0]),
];
/// The point of the left view (x does not change the pixel): the 1000 HU sphere in front of
/// sphere A.
const PET_LATERAL: [f64; 3] = [0.0, -20.0, 80.0];
/// Window (SUV), opacity, threshold (SUV) of the table.
const PET_WINDOW_SUV: (f64, f64) = (0.0, 5.0);
const PET_OPACITY: f64 = 0.5;
const PET_THRESHOLD_SUV: f64 = 2.5;
/// The threshold of the row where lesion B (SUV 4) is below it.
const PET_HIGH_THRESHOLD_SUV: f64 = 4.5;
/// Rays of the MR's table in the anterior view (y does not change the pixel): the 300 HU
/// sphere of the CT (1200 on the MR, the central ray), the 1000 HU sphere (800), the −500 HU
/// sphere (150), the air beside the body (noise of 0 to 20).
const MR_POINTS: [(&str, [f64; 3]); 4] = [
    ("sphere300", [0.0, 0.0, 64.0]),
    ("sphere1000", [50.0, 0.0, 90.0]),
    ("sphereMinus500", [-50.0, 0.0, 40.0]),
    ("air", [120.0, 0.0, 64.0]),
];
const MR_SIZE: (u32, u32) = (256, 256);
/// PET volumes up to 512 MiB of `f32`, as the viewer's 2D fusion.
const PET_BUDGET_BYTES: usize = 512 << 20;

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

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// One series of the folder: its description and instances.
type Series = (String, Vec<InstanceMeta>);

/// Modality values of each instance of a sorted stack, from its native pixel data.
fn modality_frames(stack: &ImageStack, pixels: &HashMap<String, Vec<u8>>) -> Vec<Vec<f32>> {
    stack
        .instances
        .iter()
        .map(|m| {
            let pixel = m.pixel.as_ref().expect("image pixels");
            let frame = decode_native(&pixels[&m.sop_instance_uid], pixel).expect("native pixels");
            frame.modality_values(&m.modality_lut)
        })
        .collect()
}

/// The series with the most images, sorted into a stack.
fn largest(series: BTreeMap<String, Series>) -> Option<(String, ImageStack)> {
    let (description, mut instances) = series
        .into_values()
        .max_by_key(|(_, instances)| instances.len())?;
    sort_instances(&mut instances);
    Some((description, ImageStack::from_series(instances)))
}

/// The `pet` object: the seed table of the fused 3D on the CT `volume`.
fn pet_table(
    volume: &Volume,
    description: &str,
    stack: &ImageStack,
    pixels: &HashMap<String, Vec<u8>>,
) -> Result<Value, Box<dyn std::error::Error>> {
    let frames = modality_frames(stack, pixels);
    let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
    let pet = Volume::from_stack(stack, &refs, PET_BUDGET_BYTES)?;
    // The viewer's `PetVolume::new`.
    let info = PetInfo::from_instances(&stack.instances);
    let (scale, suv) = PetScale::of(&info);
    let (lower, upper) = default_window(&pet, &scale, suv.is_ok());
    let threshold = |shown: f64| {
        if suv.is_ok() {
            scale.from_display(shown)
        } else {
            lower + 0.4 * (upper - lower)
        }
    };
    let overlay_params = |render, threshold| OverlayParams {
        render,
        lut: Colormap::HotIron.lut_rgba(),
        lower,
        upper,
        threshold,
        opacity: PET_OPACITY,
        density: OVERLAY_DENSITY,
        levels: Vec::new(),
    };
    let bone_preset = presets()
        .into_iter()
        .find(|p| p.id == "bone")
        .expect("« Os »");
    let bone = RenderParams::for_preset(&bone_preset, volume, STEP_MM);
    let size = (f64::from(SIZE.0), f64::from(SIZE.1));
    let front = Camera3D::view(View::Anterior, volume, size);
    let side = Camera3D::view(View::Left, volume, size);
    let pixel_of = |camera: &Camera3D, p: [f64; 3]| {
        let (x, y, _) = camera.project(Vec3::new(p[0], p[1], p[2]), size);
        (x.floor() as u32, y.floor() as u32)
    };
    let rgba = |overlay: Option<&Overlay>, camera: &Camera3D, p: [f64; 3]| {
        let (x, y) = pixel_of(camera, p);
        raycast_pixel_fused(volume, overlay, camera, &bone, SIZE, x, y)
    };
    let spread = |overlay: Option<&Overlay>, camera: &Camera3D, p: [f64; 3]| {
        let (x, y) = pixel_of(camera, p);
        let (mut lo, mut hi) = ([u8::MAX; 4], [0u8; 4]);
        for py in y.saturating_sub(2)..=y + 2 {
            for px in x.saturating_sub(2)..=x + 2 {
                let c = raycast_pixel_fused(volume, overlay, camera, &bone, SIZE, px, py);
                for k in 0..4 {
                    (lo[k], hi[k]) = (lo[k].min(c[k]), hi[k].max(c[k]));
                }
            }
        }
        [lo, hi]
    };
    let picked = |overlay: Option<&Overlay>, p: [f64; 3]| {
        let (x, y, _) = front.project(Vec3::new(p[0], p[1], p[2]), size);
        let hit = pick_fused(volume, overlay, &front, &bone, SIZE, (x, y));
        hit.map(|h| {
            json!({
                "at": [round2(h.x), round2(h.y), round2(h.z)],
                "slice": volume.world_to_voxel(h).2.round(),
            })
        })
    };
    let mut points = Map::new();
    for (name, p) in PET_POINTS {
        let (x, y) = pixel_of(&front, p);
        points.insert(name.into(), json!({ "at": p, "pixel": [x, y] }));
    }
    let (x, y) = pixel_of(&side, PET_LATERAL);
    points.insert(
        "lateral".into(),
        json!({ "view": "Left", "at": PET_LATERAL, "pixel": [x, y] }),
    );
    let table = |overlay: Option<&Overlay>| {
        let mut values = Map::new();
        let mut spreads = Map::new();
        for (name, p) in PET_POINTS {
            values.insert(name.into(), json!(rgba(overlay, &front, p)));
            spreads.insert(name.into(), json!(spread(overlay, &front, p)));
        }
        values.insert("lateral".into(), json!(rgba(overlay, &side, PET_LATERAL)));
        spreads.insert("lateral".into(), json!(spread(overlay, &side, PET_LATERAL)));
        values.insert("spread".into(), Value::Object(spreads));
        values.insert("pickLesion".into(), json!(picked(overlay, PET_POINTS[1].1)));
        values.insert(
            "pickSphere1000".into(),
            json!(picked(overlay, PET_POINTS[2].1)),
        );
        values
    };
    let mip = overlay_params(OverlayRender::Mip, threshold(PET_THRESHOLD_SUV));
    let vol = overlay_params(OverlayRender::Volume, threshold(PET_THRESHOLD_SUV));
    let high = overlay_params(OverlayRender::Volume, threshold(PET_HIGH_THRESHOLD_SUV));
    let with = |params| Overlay {
        volume: &pet,
        params,
    };
    let mut volume_table = table(Some(&with(&vol)));
    volume_table.insert(
        "lesionThreshold45".into(),
        json!(rgba(Some(&with(&high)), &front, PET_POINTS[1].1)),
    );
    Ok(json!({
        "series": description,
        "dims": [pet.cols, pet.rows, pet.slices],
        "spacing": [pet.col_spacing, pet.row_spacing, pet.slice_spacing],
        "unit": scale.unit.label(),
        "factor": scale.factor,
        "suv": suv.is_ok(),
        "window": [lower, upper],
        "windowShown": [scale.to_display(lower), scale.to_display(upper)],
        "threshold": threshold(PET_THRESHOLD_SUV),
        "thresholdShown": PET_THRESHOLD_SUV,
        "highThresholdShown": PET_HIGH_THRESHOLD_SUV,
        "suvWindow": [PET_WINDOW_SUV.0, PET_WINDOW_SUV.1],
        "opacity": PET_OPACITY,
        "density": OVERLAY_DENSITY,
        "colormap": Colormap::HotIron.key(),
        "preset": "bone",
        "lateralCamera": side,
        "points": points,
        "ctAlone": table(None),
        "mip": table(Some(&with(&mip))),
        "volume": volume_table,
    }))
}

/// Largest side of a mask texture (the WebGL2 `MAX_3D_TEXTURE_SIZE` of the e2e browser).
const MAX_SIDE: usize = 2048;
/// The seed's closed structures shown in the 3D, in file order.
const STRUCTURES: [&str; 4] = ["Corps", "GTV", "Anneau", "Lacunaire"];
/// Wash and shells of the dose: the 2D's default opacity.
const DOSE_OPACITY: f64 = 0.5;

/// The RT files of the folder (`--rt`), as Part 10 bytes with their series description.
#[derive(Default)]
struct RtFiles {
    structures: Vec<Vec<u8>>,
    segs: Vec<(String, Vec<u8>)>,
    plans: Vec<Vec<u8>>,
    /// The Series Number of each of `plans`.
    plan_series: Vec<Option<i32>>,
    doses: Vec<InstanceMeta>,
}

/// What a surface of the 3D is drawn from.
enum Source<'a> {
    Roi(&'a RoiGeometry),
    /// A segment of a layer, at its iso-level (`BINARY_ISO`, or `fraction_iso` of a fractional
    /// layer's window).
    Segment {
        layer: &'a SegLayer,
        number: u8,
        iso: f32,
    },
}

/// A surface of the 3D, as the viewer's candidates (`vrt_surfaces`, spec §5).
struct Object<'a> {
    name: String,
    rgb: [u8; 3],
    external: bool,
    source: Source<'a>,
}

impl Object<'_> {
    fn boxed(&self, native: &NativeGrid) -> Option<IndexBox> {
        match &self.source {
            Source::Roi(roi) => roi_bounds(roi, native),
            Source::Segment { layer, number, .. } => {
                layer_bounds(&layer.map, &[*number]).into_iter().next()?
            }
        }
    }
}

/// The masks of `objects` as the viewer plans and fills them, with their surface objects at the
/// default opacities (those of `hidden` at 0); `edited`: objects of the edited layer.
struct Built {
    plan: MaskPlan,
    masks: Vec<MaskVolume>,
    objects: Vec<SurfaceObject>,
    names: Vec<String>,
}

fn build(objects: &[Object], native: &NativeGrid, edited: &[usize]) -> Built {
    let boxes: Vec<Option<IndexBox>> = objects.iter().map(|o| o.boxed(native)).collect();
    let plan = plan_masks(native, &boxes, edited, MASK_BUDGET_TEXELS, MAX_SIDE);
    let mut surfaces: Vec<SurfaceObject> = objects
        .iter()
        .map(|o| SurfaceObject {
            texture: usize::MAX,
            channel: 0,
            rgb: o.rgb,
            alpha: if o.external {
                DEFAULT_SURFACE_OPACITY * EXTERNAL_OPACITY_FACTOR
            } else {
                DEFAULT_SURFACE_OPACITY
            },
            iso: match o.source {
                Source::Roi(_) => BINARY_ISO,
                Source::Segment { iso, .. } => iso,
            },
            pickable: !o.external,
        })
        .collect();
    let masks = plan
        .textures
        .iter()
        .enumerate()
        .map(|(t, planned)| {
            let grid = planned.grid;
            let slice = grid.dims[0] * grid.dims[1] * MASK_CHANNELS;
            let mut texels = vec![0u8; slice * grid.dims[2]];
            for (channel, &o) in planned.objects.iter().enumerate() {
                (surfaces[o].texture, surfaces[o].channel) = (t, channel);
                match &objects[o].source {
                    Source::Roi(roi) => {
                        let mut raster = RoiRaster::new(roi, &grid);
                        for (k, out) in texels.chunks_exact_mut(slice).enumerate() {
                            raster.slice(k, channel, out);
                        }
                    }
                    Source::Segment { layer, number, .. } => {
                        for (k, out) in texels.chunks_exact_mut(slice).enumerate() {
                            let fractions = layer.fractions.as_ref();
                            let objects = [(*number, channel)];
                            seg_coverage_slice(&layer.map, fractions, &objects, &grid, k, out);
                        }
                    }
                }
            }
            MaskVolume::from_texels(grid, &texels)
        })
        .collect();
    // An object left without a texture is drawn nowhere.
    for s in &mut surfaces {
        if s.texture == usize::MAX {
            (s.texture, s.alpha) = (0, 0.0);
        }
    }
    Built {
        plan,
        masks,
        objects: surfaces,
        names: objects.iter().map(|o| o.name.clone()).collect(),
    }
}

/// The viewer's order of structures: as listed, `EXTERNAL` last (a stable sort).
fn external_last(mut objects: Vec<Object<'_>>) -> Vec<Object<'_>> {
    objects.sort_by_key(|o| o.external);
    objects
}

/// The viewer's `rtstruct::geometry_reference` of the CT: its frame of reference, normal and
/// mean distance between slices.
fn geometry_reference(stack: &ImageStack) -> GeometryReference {
    let planes: Vec<_> = (0..stack.len()).filter_map(|i| stack.plane(i)).collect();
    let normal = planes.first().map(|p| p.normal());
    let spacing = match normal {
        Some(n) if planes.len() > 1 => {
            let (lo, hi) = planes
                .iter()
                .map(|p| p.position.dot(n))
                .fold((f64::MAX, f64::MIN), |(lo, hi), d| (lo.min(d), hi.max(d)));
            Some((hi - lo) / (planes.len() - 1) as f64).filter(|s| *s > 1e-6)
        }
        _ => None,
    };
    GeometryReference {
        frame_of_reference_uid: stack
            .instances
            .first()
            .and_then(|m| m.frame_of_reference_uid.clone())
            .filter(|f| !f.is_empty()),
        normal,
        spacing,
    }
}

/// The smallest stored fraction a fractional layer's window from `lower` draws (the viewer's
/// `FractionDisplay::lowest_stored`).
fn lowest_stored(lower: f32) -> u8 {
    (1..=FULL_FRACTION)
        .find(|&b| f32::from(b) / f32::from(FULL_FRACTION) >= lower)
        .unwrap_or(FULL_FRACTION)
}

/// Pixels and picks of scenes on the CT, in `SIZE` images.
struct Probe<'a> {
    volume: &'a Volume,
    front: Camera3D,
    back: Camera3D,
    above: Camera3D,
    below: Camera3D,
}

impl Probe<'_> {
    /// The device pixel holding the projection of `p` in `view`.
    fn pixel_at(&self, view: View, p: [f64; 3]) -> [u32; 2] {
        let size = (f64::from(SIZE.0), f64::from(SIZE.1));
        let (x, y, _) = self.camera(view).project(Vec3::new(p[0], p[1], p[2]), size);
        [x.floor() as u32, y.floor() as u32]
    }

    fn camera(&self, view: View) -> &Camera3D {
        match view {
            View::Posterior => &self.back,
            View::Head => &self.above,
            View::Feet => &self.below,
            _ => &self.front,
        }
    }

    fn pixel(&self, scene: &Scene, view: View, params: &RenderParams, p: [f64; 3]) -> [u8; 4] {
        let [x, y] = self.pixel_at(view, p);
        raycast_pixel_scene(self.volume, scene, self.camera(view), params, SIZE, x, y)
    }

    /// The pick under the projection of `p`: its point, `ct` / `overlay` / `surface`, and the
    /// name of the surface (`names`).
    fn pick(
        &self,
        scene: &Scene,
        view: View,
        params: &RenderParams,
        p: [f64; 3],
        names: &[String],
    ) -> Value {
        let camera = self.camera(view);
        let size = (f64::from(SIZE.0), f64::from(SIZE.1));
        let (x, y, _) = camera.project(Vec3::new(p[0], p[1], p[2]), size);
        let picked: Option<ScenePick> =
            pick_scene(self.volume, scene, camera, params, SIZE, (x, y));
        picked.map_or(Value::Null, |pick| {
            let (hit, name) = match pick.hit {
                Hit::Ct => ("ct", Value::Null),
                Hit::Overlay => ("overlay", Value::Null),
                Hit::Surface(i) => ("surface", json!(names.get(i))),
            };
            let q = pick.point;
            json!({ "at": [round2(q.x), round2(q.y), round2(q.z)], "hit": hit, "name": name })
        })
    }
}

fn scene_of(built: &Built) -> Scene<'_> {
    Scene {
        overlay: None,
        surfaces: Some(Surfaces {
            masks: &built.masks,
            objects: &built.objects,
        }),
    }
}

/// The `rt` and `dose` objects: the rows of the seed table of the 3D's surfaces and dose.
fn rt_tables(
    volume: &Volume,
    stack: &ImageStack,
    files: &RtFiles,
    pixels: &HashMap<String, Vec<u8>>,
) -> Result<(Value, Value), Box<dyn std::error::Error>> {
    let native = native_grid(stack, 0..stack.len())?;
    let rtstruct = decode_rtstruct(
        files
            .structures
            .first()
            .ok_or("no RTSTRUCT in the folder")?,
    )?;
    let geometry = StructureGeometry::build(&rtstruct, &geometry_reference(stack));
    let roi = |name: &str| {
        geometry
            .rois
            .iter()
            .find(|g| g.name == name && g.status == RoiStatus::Shown)
            .ok_or_else(|| format!("no structure « {name} » shown"))
    };
    let structure = |name: &str| -> Result<Object, String> {
        let g = roi(name)?;
        Ok(Object {
            name: name.to_owned(),
            rgb: g.color,
            external: g.is_external(),
            source: Source::Roi(g),
        })
    };
    let structures = || -> Result<Vec<Object>, String> {
        let objects: Result<Vec<_>, _> = STRUCTURES.iter().map(|n| structure(n)).collect();
        Ok(external_last(objects?))
    };
    let named = |names: &[&str]| -> Result<Vec<Object>, String> {
        let objects: Result<Vec<_>, _> = names.iter().map(|n| structure(n)).collect();
        Ok(external_last(objects?))
    };
    // The SEGs, decoded on the CT as the viewer loads them.
    let mut segs: BTreeMap<String, Vec<SegLayer>> = BTreeMap::new();
    for (description, bytes) in &files.segs {
        segs.insert(description.clone(), decode_seg_layers(bytes, stack)?.layers);
    }
    let layers = |description: &str| {
        segs.get(description)
            .ok_or_else(|| format!("no SEG « {description} » in the folder"))
    };
    let segments = |description: &str, iso: f32| -> Result<Vec<Object>, String> {
        Ok(layers(description)?
            .iter()
            .flat_map(|layer| {
                layer.segments.iter().map(move |s| Object {
                    name: s.label.clone(),
                    rgb: s.color,
                    external: false,
                    source: Source::Segment {
                        layer,
                        number: s.number,
                        iso,
                    },
                })
            })
            .collect())
    };

    let size = (f64::from(SIZE.0), f64::from(SIZE.1));
    let probe = Probe {
        volume,
        front: Camera3D::view(View::Anterior, volume, size),
        back: Camera3D::view(View::Posterior, volume, size),
        above: Camera3D::view(View::Head, volume, size),
        below: Camera3D::view(View::Feet, volume, size),
    };
    let bone_preset = presets()
        .into_iter()
        .find(|p| p.id == "bone")
        .ok_or("« Os »")?;
    let bone = RenderParams::for_preset(&bone_preset, volume, STEP_MM);
    // « CT transparente »: « Os » at opacity × 0, the CT composites nothing.
    let clear = RenderParams {
        lut: bake_lut(&bone_preset.tf, 0.0, LUT_SIZE),
        ..bone.clone()
    };
    let (a, h) = (View::Anterior, View::Head);
    // The points of the table and their device pixels, per view.
    let mut points = Map::new();
    for (name, view, p) in [
        ("corps", a, [0.0, 0.0, 110.0]),
        ("centre", a, [0.0, 0.0, 64.0]),
        ("centreAbove", h, [0.0, 0.0, 64.0]),
        ("centreBelow", View::Feet, [0.0, 0.0, 64.0]),
        ("centreBehind", View::Posterior, [0.0, 0.0, 64.0]),
        ("lacunairePlate", a, [-70.5, 0.0, 100.0]),
        ("lacunaireGap", a, [-70.5, 0.0, 105.0]),
        ("ring", h, [44.5, 59.5, 64.0]),
        ("ringHole", h, [59.5, 59.5, 64.0]),
        ("overlap", a, [20.0, 0.0, 64.0]),
        ("bone", a, [50.0, 0.0, 90.0]),
    ] {
        points.insert(
            name.into(),
            json!({ "view": format!("{view:?}"), "at": p, "pixel": probe.pixel_at(view, p) }),
        );
    }

    // Native boxes and mask grids.
    let mut boxes = Map::new();
    for name in STRUCTURES {
        let b = roi_bounds(roi(name)?, &native);
        boxes.insert(name.into(), json!(b.map(|b| [b.lo, b.hi])));
    }
    let plan_json = |built: &Built| {
        let textures: Vec<Vec<&str>> = built
            .plan
            .textures
            .iter()
            .map(|t| t.objects.iter().map(|&o| built.names[o].as_str()).collect())
            .collect();
        json!({
            "grids": built.plan.grids_attr(),
            "texels": built.plan.texels(),
            "dropped": built.plan.dropped,
            "textures": textures,
        })
    };
    let all = build(&structures()?, &native, &[]);
    // A segment painted in the edited layer: 3 × 3 voxels of one slice.
    let mut painted = SegLayer {
        map: oxideviewer_core::seg::Labelmap::new(native.dims[0], native.dims[1], native.dims[2]),
        segments: vec![oxideviewer_core::seg::Segment::new(1)],
        fractions: None,
    };
    for (c, r) in (0..9).map(|i| (127 + i % 3, 127 + i / 3)) {
        painted.map.set(c, r, 32, 1);
    }
    let edited_segment = || Object {
        name: "edited".into(),
        rgb: painted.segments[0].color,
        external: false,
        source: Source::Segment {
            layer: &painted,
            number: 1,
            iso: BINARY_ISO,
        },
    };
    let mut with_edited = vec![edited_segment()];
    with_edited.extend(structures()?);
    let edited = build(&with_edited, &native, &[0]);
    let edited_alone = build(&[edited_segment()], &native, &[0]);
    // The edited layer's texture over a large CT: 512 × 512 × 300 voxels of 0.7 × 0.7 × 2.5 mm.
    let large = NativeGrid {
        dims: [512, 512, 300],
        spacing: [0.7, 0.7, 2.5],
        ..native
    };
    let corner = IndexBox {
        lo: [10, 10, 10],
        hi: [12, 12, 10],
    };
    let large_plan = plan_masks(&large, &[Some(corner)], &[0], MASK_BUDGET_TEXELS, MAX_SIDE);
    let large_grid = large_plan.textures.first().map(|t| t.grid);

    // The GTV along x = y = 0: its entries seen from the feet (z = 35) and from the head (93).
    let gtv = build(&named(&["GTV"])?, &native, &[]);
    let names = &gtv.names;
    let centre = [0.0, 0.0, 64.0];
    let feet = probe.pick(&scene_of(&gtv), View::Feet, &clear, centre, names);
    let head = probe.pick(&scene_of(&gtv), h, &clear, centre, names);

    // The rows with the CT transparent.
    let mut transparent = Map::new();
    let mut row = |key: &str, value: Value| {
        transparent.insert(key.into(), value);
    };
    let corps = build(&named(&["Corps"])?, &native, &[]);
    row(
        "corps110",
        json!(probe.pixel(&scene_of(&corps), a, &clear, [0.0, 0.0, 110.0])),
    );
    row(
        "gtv64",
        json!(probe.pixel(&scene_of(&gtv), a, &clear, centre)),
    );
    row(
        "gtv64Pick",
        probe.pick(&scene_of(&gtv), a, &clear, centre, &gtv.names),
    );
    let corps_gtv = build(&named(&["Corps", "GTV"])?, &native, &[]);
    row(
        "corpsGtv64",
        json!(probe.pixel(&scene_of(&corps_gtv), a, &clear, centre)),
    );
    let lacunaire = build(&named(&["Lacunaire"])?, &native, &[]);
    for (key, z) in [("lacunaire100", 100.0), ("lacunaire105", 105.0)] {
        let p = [-70.5, 0.0, z];
        row(key, json!(probe.pixel(&scene_of(&lacunaire), a, &clear, p)));
    }
    let anneau = build(&named(&["Anneau"])?, &native, &[]);
    let (ring, hole) = ([44.5, 59.5, 64.0], [59.5, 59.5, 64.0]);
    row(
        "anneau",
        json!(probe.pixel(&scene_of(&anneau), h, &clear, ring)),
    );
    row(
        "anneauHole",
        json!(probe.pixel(&scene_of(&anneau), h, &clear, hole)),
    );
    let corps_anneau = build(&named(&["Corps", "Anneau"])?, &native, &[]);
    row(
        "corpsAnneauHole",
        json!(probe.pixel(&scene_of(&corps_anneau), h, &clear, hole)),
    );
    // Cropped from the feet to z ≤ 64 (65 mm above the edge of voxel 0 at z = −1).
    let mut cut = clear.clone();
    cut.crop.max[2] = 65.0;
    row(
        "gtvCropped64",
        json!({
            "crop": { "axis": 2, "min": 0.0, "max": cut.crop.max[2] },
            "pixel": probe.pixel(&scene_of(&gtv), h, &cut, centre),
            "pick": probe.pick(&scene_of(&gtv), h, &cut, centre, &gtv.names),
        }),
    );
    for (key, lower) in [("probability50", 0.5f32), ("probability25", 0.25)] {
        let stored = if lower == 0.5 {
            HALF_FRACTION
        } else {
            lowest_stored(lower)
        };
        let built = build(
            &segments("Probabilité", fraction_iso(stored))?,
            &native,
            &[],
        );
        row(
            key,
            json!({
                "lowestStored": stored,
                "iso": fraction_iso(stored),
                "pixel": probe.pixel(&scene_of(&built), a, &clear, centre),
                "pick": probe.pick(&scene_of(&built), a, &clear, centre, &built.names),
            }),
        );
    }
    let mut overlap = build(&segments("Chevauchement", BINARY_ISO)?, &native, &[]);
    let line = [20.0, 0.0, 64.0];
    let shown = probe.pixel(&scene_of(&overlap), a, &clear, line);
    let picked = probe.pick(&scene_of(&overlap), a, &clear, line, &overlap.names);
    let sphere = overlap.names.iter().position(|n| n == "Sphère 300 HU");
    if let Some(i) = sphere {
        overlap.objects[i].alpha = 0.0;
    }
    row(
        "overlap",
        json!({
            "segments": overlap.names,
            "grids": overlap.plan.grids_attr(),
            "pixel": shown,
            "pick": picked,
            "pickSphereHidden": probe.pick(&scene_of(&overlap), a, &clear, line, &overlap.names),
        }),
    );

    // The rows in « Os ».
    let mut os = Map::new();
    let bone_point = [50.0, 0.0, 90.0];
    os.insert(
        "structures64".into(),
        json!({
            "pixel": probe.pixel(&scene_of(&all), a, &bone, centre),
            "pick": probe.pick(&scene_of(&all), a, &bone, centre, &all.names),
        }),
    );
    os.insert(
        "structures90".into(),
        json!({
            "pixel": probe.pixel(&scene_of(&all), a, &bone, bone_point),
            "pick": probe.pick(&scene_of(&all), a, &bone, bone_point, &all.names),
        }),
    );
    let mut with_sphere = segments("Sphère 1000 HU", BINARY_ISO)?;
    with_sphere.extend(structures()?);
    let with_sphere = build(&with_sphere, &native, &[]);
    os.insert(
        "withSeg90".into(),
        json!({
            "grids": with_sphere.plan.grids_attr(),
            "pixel": probe.pixel(&scene_of(&with_sphere), a, &bone, bone_point),
            "pick": probe.pick(&scene_of(&with_sphere), a, &bone, bone_point, &with_sphere.names),
        }),
    );
    // Every object hidden: the CT alone, byte for byte, at the points of the VRT table.
    let mut hidden = build(&structures()?, &native, &[]);
    for o in &mut hidden.objects {
        o.alpha = 0.0;
    }
    let alone = Scene::default();
    let same = POINTS.iter().all(|(_, p)| {
        probe.pixel(&scene_of(&hidden), a, &bone, *p) == probe.pixel(&alone, a, &bone, *p)
    });
    os.insert(
        "allHidden64".into(),
        json!({
            "pixel": probe.pixel(&scene_of(&hidden), a, &bone, centre),
            "ctAlone": probe.pixel(&alone, a, &bone, centre),
            "sameAtPoints": same,
        }),
    );

    // Marks: the points and open lines of the structures drawn on the CT.
    let marks = geometry
        .rois
        .iter()
        .filter(|g| g.status == RoiStatus::Shown && (!g.points.is_empty() || !g.lines.is_empty()))
        .count();
    let (ix, iy, _) = probe.front.project(Vec3::new(0.0, 0.0, 64.0), size);

    let rt = json!({
        "structure": rtstruct.label,
        "nativeDims": native.dims,
        "points": points,
        "boxes": boxes,
        "structuresOnly": plan_json(&all),
        "withEdited": plan_json(&edited),
        "editedOnly": plan_json(&edited_alone),
        "editedLarge": {
            "dims": large.dims,
            "spacing": large.spacing,
            "factors": large_grid.map(|g| g.factors),
            "grid": large_grid.map(|g| g.dims),
        },
        "gtvAlongZ": { "fromFeet": feet, "fromHead": head },
        "transparent": transparent,
        "bone": os,
        "marks": marks,
        "isocentre": { "at": [0.0, 0.0, 64.0], "projected": [ix, iy], "pixel": [ix.floor(), iy.floor()] },
    });

    // The dose: the instance shown first, its volume and its reference.
    let mut instances = files.doses.clone();
    sort_instances(&mut instances);
    let dose_stack = ImageStack::from_series(instances);
    let infos: Vec<DoseInfo> = dose_stack
        .instances
        .iter()
        .map(DoseInfo::from_instance)
        .collect();
    let chosen = choose_instance(&infos).ok_or("no RT Dose in the folder")?;
    let (info, meta) = (&infos[chosen], &dose_stack.instances[chosen]);
    let pixel = meta.pixel.as_ref().ok_or("RT Dose without pixels")?;
    let mut builder =
        VolumeBuilder::for_frames(&dose_stack, dose_stack.frames_of(chosen), 1 << 30)?;
    let len = frame_byte_len(pixel).ok_or("frame too large")?;
    for (k, bytes) in pixels[&meta.sop_instance_uid].chunks(len).enumerate() {
        let frame = decode_native(bytes, pixel)?;
        builder.insert(k, &frame.modality_values(&meta.modality_lut));
    }
    let dose = builder.finish()?;
    let maximum = f64::from(dose.value_range().1);
    let plans: Vec<RtPlan> = files
        .plans
        .iter()
        .map(|b| decode_rtplan(b))
        .collect::<Result<_, _>>()?;
    let plan = match &info.referenced_plan {
        None => Err(PlanUnavailable::NoReference),
        Some(sop) => plans
            .iter()
            .find(|p| &p.sop_uid == sop)
            .ok_or(PlanUnavailable::NotFound),
    };
    let reference = reference_dose(info, plan, maximum, None);
    let (lower, upper) = dose_window(reference.gy, DEFAULT_WINDOW_PCT);
    let dose_params = |render, percent: &[f64], opacity: f64| OverlayParams {
        render,
        lut: Colormap::Rainbow.lut_rgba(),
        lower,
        upper,
        threshold: lower,
        opacity,
        density: OVERLAY_DENSITY,
        levels: percent
            .iter()
            .map(|&p| IsoLevel {
                value: reference.gy * p / 100.0,
                rgb: isodose_color(p),
            })
            .collect(),
    };
    let iso = OverlayRender::Isosurfaces;
    let with_dose = |p| Scene {
        overlay: Some(Overlay {
            volume: &dose,
            params: p,
        }),
        surfaces: None,
    };
    let none: [String; 0] = [];
    let only_95 = dose_params(iso, &[95.0], DOSE_OPACITY);
    // At opacity 1 a shell is 0.5 per traversal: the first one crossed is picked.
    let solid_95 = dose_params(iso, &[95.0], 1.0);
    let eight = dose_params(iso, &PRESET_STANDARD, DOSE_OPACITY);
    let wash = dose_params(OverlayRender::Mip, &[], DOSE_OPACITY);
    let dose_json = json!({
        "series": dose_stack.instances[chosen].series_uid,
        "summation": info.summation.key(),
        "dims": [dose.cols, dose.rows, dose.slices],
        "spacing": [dose.col_spacing, dose.row_spacing, dose.slice_spacing],
        "origin": [dose.origin.x, dose.origin.y, dose.origin.z],
        "maximum": maximum,
        "reference": reference.gy,
        "referenceSource": reference.source.key(),
        "levelsPercent": PRESET_STANDARD,
        "levelsGy": eight.levels.iter().map(|l| l.value).collect::<Vec<_>>(),
        "levelColours": eight.levels.iter().map(|l| l.rgb).collect::<Vec<_>>(),
        "opacity": DOSE_OPACITY,
        "shellAlpha": eight.shell_alpha(),
        "washWindow": [lower, upper],
        "washColormap": Colormap::Rainbow.key(),
        "only95": {
            "pixel": probe.pixel(&with_dose(&only_95), a, &clear, centre),
            "frontCrossing": probe.pick(&with_dose(&solid_95), a, &clear, centre, &none),
            "backCrossing": probe.pick(&with_dose(&solid_95), View::Posterior, &clear, centre, &none),
        },
        "eight": {
            "front": probe.pixel(&with_dose(&eight), a, &clear, centre),
            "above": probe.pixel(&with_dose(&eight), h, &clear, centre),
            "frontPick": probe.pick(&with_dose(&eight), a, &clear, centre, &none),
        },
        "boneIsosurfaces": {
            "pixel": probe.pixel(&with_dose(&eight), a, &bone, centre),
            "pick": probe.pick(&with_dose(&eight), a, &bone, centre, &none),
        },
        "boneWash": {
            "pixel": probe.pixel(&with_dose(&wash), a, &bone, centre),
            "pick": probe.pick(&with_dose(&wash), a, &bone, centre, &none),
        },
    });
    Ok((rt, dose_json))
}

/// Centre and radius (mm) of the phantom's 1000 HU sphere.
const SPHERE_1000: [f64; 3] = [50.0, -30.0, 90.0];
const SPHERE_1000_RADIUS_MM: f64 = 15.0;
/// Control point of « Arc » at gantry 0 (181° + 18 × 358° / 36).
const ARC_GANTRY_0: usize = 18;

/// The path length (mm of water) of a DRR pixel. The oracle gives bytes: its grey is read back
/// through ever narrower `LinearExact` windows (2 mm, 0.1 mm, then 0.005 mm per level), each
/// centred on the previous estimate, which stays within its span: ± 0.0025 mm.
fn drr_path_mm(volume: &Volume, camera: &Camera3D, params: &RenderParams, x: u32, y: u32) -> f64 {
    let (mut centre, mut width) = (255.0, 510.0);
    for _ in 0..3 {
        let narrow = RenderParams {
            voi: VoiWindow {
                center: centre,
                width,
                function: VoiFunction::LinearExact,
            },
            ..params.clone()
        };
        let grey = raycast_pixel(volume, camera, &narrow, SIZE, x, y)[0];
        centre += (f64::from(grey) / 255.0 - 0.5) * width;
        width /= 20.0;
    }
    (centre * 100.0).round() / 100.0
}

/// The whole `SIZE` image of `camera`, its rows cast on every core (`raycast_pixel`: the pixels
/// of `raycast`).
fn image(volume: &Volume, camera: &Camera3D, params: &RenderParams) -> Vec<u8> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(64)) as u32;
    let rows = SIZE.1.div_ceil(threads);
    std::thread::scope(|scope| {
        let parts: Vec<_> = (0..threads)
            .map(|k| {
                scope.spawn(move || {
                    let mut out = Vec::new();
                    for y in (k * rows)..((k + 1) * rows).min(SIZE.1) {
                        for x in 0..SIZE.0 {
                            out.extend(raycast_pixel(volume, camera, params, SIZE, x, y));
                        }
                    }
                    out
                })
            })
            .collect();
        parts
            .into_iter()
            .flat_map(|part| part.join().expect("a row of the image"))
            .collect()
    })
}

/// The `plan` object: the pixel rows of the seed table of the 3D's plan (« Os » and « DRR », view
/// A and the beam's-eye view of « AP »), and the check that the image of « Arc » at its point 18
/// is that of « AP ».
fn plan_table(volume: &Volume, files: &RtFiles) -> Result<Value, Box<dyn std::error::Error>> {
    // The plan of series 9 (« Plan fantôme »), else the folder's first.
    let bytes = files
        .plans
        .iter()
        .zip(&files.plan_series)
        .find(|(_, s)| **s == Some(PHANTOM_PLAN_SERIES))
        .map(|(b, _)| b)
        .or(files.plans.first())
        .ok_or("no RTPLAN in the folder")?;
    let plan = decode_rtplan(bytes)?;
    let beam = |name: &str| {
        plan.beams
            .iter()
            .find(|b| b.name == name)
            .ok_or_else(|| format!("no beam « {name} » in the plan"))
    };
    let size = (f64::from(SIZE.0), f64::from(SIZE.1));
    let beam_eye = |name: &str, point: usize| -> Result<Camera3D, String> {
        let b = beam(name)?;
        let frame = beam_frame(&plan, b, point).map_err(|e| format!("{name}: {e:?}"))?;
        let field = aperture(b, point).ok();
        Ok(Camera3D::beam_eye(
            &frame,
            bev_half_mm(&frame, field.as_ref()),
            size,
        ))
    };
    let bev = beam_eye("AP", 0)?;
    let arc = beam_eye("Arc", ARC_GANTRY_0)?;
    let front = Camera3D::view(View::Anterior, volume, size);
    let params = |id: &str, step: f32| -> Result<RenderParams, String> {
        let p = preset(id).ok_or_else(|| format!("no preset « {id} »"))?;
        Ok(RenderParams::for_preset(&p, volume, step))
    };
    let bone = params("bone", STEP_MM)?;
    let drr = params("drr", STEP_MM)?;
    let bony = RenderParams {
        drr_shift: 1000.0,
        ..drr.clone()
    };
    // Twice the step: the interaction's.
    let coarse = params("drr", 2.0 * STEP_MM)?;

    let pixel_of = |camera: &Camera3D, p: [f64; 3]| {
        let (x, y, _) = camera.project(Vec3::new(p[0], p[1], p[2]), size);
        [x.floor() as u32, y.floor() as u32]
    };
    let row = |camera: &Camera3D, params: &RenderParams, p: [f64; 3]| {
        let [x, y] = pixel_of(camera, p);
        let rgba = raycast_pixel(volume, camera, params, SIZE, x, y);
        let mut out = json!({ "at": p, "pixel": [x, y], "rgba": rgba });
        if params.mode == Mode::Drr {
            out["pathMm"] = json!(drr_path_mm(volume, camera, params, x, y));
        }
        out
    };
    // The pick at the centre of the pixel showing `p`, with how far behind the 1000 HU sphere's
    // front face it lies along its ray (mm) and from the sphere's centre.
    let picked = |camera: &Camera3D, params: &RenderParams, p: [f64; 3]| {
        let [x, y] = pixel_of(camera, p);
        let at = (f64::from(x) + 0.5, f64::from(y) + 0.5);
        let ray = camera.ray(at.0, at.1, size);
        let centre = Vec3::new(SPHERE_1000[0], SPHERE_1000[1], SPHERE_1000[2]);
        let m = (centre - ray.origin).dot(ray.direction);
        let h2 = (centre - ray.origin).norm().powi(2) - m * m;
        let front_face = m - (SPHERE_1000_RADIUS_MM.powi(2) - h2).max(0.0).sqrt();
        pick(volume, camera, params, SIZE, at).map_or(Value::Null, |q| {
            json!({
                "pixel": [at.0, at.1],
                "at": [round2(q.x), round2(q.y), round2(q.z)],
                "behindFrontMm": round2((q - ray.origin).dot(ray.direction) - front_face),
                "fromCentreMm": round2((q - centre).norm()),
            })
        })
    };
    let (centre, water, bone_point, minus500, air) = (
        [0.0, 0.0, 64.0],
        [0.0, 0.0, 110.0],
        [50.0, 0.0, 90.0],
        [-50.0, 0.0, 40.0],
        [120.0, 0.0, 64.0],
    );
    let iso = [0.0, 0.0, 64.0];

    // The image of the volume of « Arc » at gantry 0: that of « AP », byte for byte.
    let mut same = Map::new();
    for (id, p) in [("bone", &bone), ("drr", &drr)] {
        let (of_ap, of_arc) = (image(volume, &bev, p), image(volume, &arc, p));
        let (ap_pixels, arc_pixels) = (of_ap.as_chunks::<4>().0, of_arc.as_chunks::<4>().0);
        let differing = ap_pixels
            .iter()
            .zip(arc_pixels)
            .filter(|(a, b)| a != b)
            .count();
        if differing > 0 || of_ap.len() != of_arc.len() {
            return Err(format!(
                "« Arc » at point {ARC_GANTRY_0}: {differing} pixels of « {id} » differ from « AP »"
            )
            .into());
        }
        same.insert(id.into(), json!(true));
    }

    Ok(json!({
        "plan": plan.label,
        "size": [SIZE.0, SIZE.1],
        "stepMm": STEP_MM,
        "bevCamera": {
            "beam": "AP",
            "eye": bev.eye.map(|e| [e.x, e.y, e.z]),
            "target": [bev.target.x, bev.target.y, bev.target.z],
            "scale": bev.scale,
            "labels": orientation_labels(&bev),
        },
        "boneA": { "centre": row(&front, &bone, centre) },
        "boneBevAp": {
            "centre": row(&bev, &bone, iso),
            "sphere1000": row(&bev, &bone, SPHERE_1000),
            "pick": picked(&bev, &bone, SPHERE_1000),
        },
        "drrA": {
            "centre": row(&front, &drr, centre),
            "water": row(&front, &drr, water),
            "sphere1000": row(&front, &drr, bone_point),
            "sphereMinus500": row(&front, &drr, minus500),
            "air": row(&front, &drr, air),
            "shift1000": {
                "centre": row(&front, &bony, centre),
                "sphere1000": row(&front, &bony, bone_point),
                "water": row(&front, &bony, water),
            },
            "step2x": row(&front, &coarse, centre),
        },
        "drrBevAp": {
            "centre": row(&bev, &drr, iso),
            "sphere1000": row(&bev, &drr, SPHERE_1000),
            "pick": picked(&bev, &drr, SPHERE_1000),
        },
        "arcPoint18SameImage": same,
    }))
}

/// Series Number of the plan « Plan fantôme » (`--with-rtdose`).
const PHANTOM_PLAN_SERIES: i32 = 9;
/// Series Numbers of the plans of `--with-rt-plans`: « Halcyon » (dual-layer MLC), « Électrons »
/// (applicator and insert), « Protons » (RT Ion Plan, energy layers and spots), « Table
/// inclinée » (table top pitch and roll).
const EXTENDED_PLAN_SERIES: [i32; 4] = [22, 23, 24, 25];
/// A beam whose axis leaves the image plane by more than this sine is oblique in 2D
/// (`plan_layer::IN_PLANE_SIN`).
const IN_PLANE_SIN: f64 = 0.17;

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// A patient point of the beam's-eye view `camera` (512 × 512 device pixels) with its
/// projection: `{ at: [x, y, z] (LPS mm), pixel: [x, y] (device pixels, unfloored, 3 decimals) }`.
fn projected(camera: &Camera3D, p: Vec3) -> Value {
    let (x, y, _) = camera.project(p, (f64::from(SIZE.0), f64::from(SIZE.1)));
    json!({ "at": [p.x, p.y, p.z], "pixel": [round3(x), round3(y)] })
}

/// The `extendedPlans` object (`--plan` on a folder of `--with-rt-plans`): for each plan of
/// `EXTENDED_PLAN_SERIES`, by Series Number, each beam at its first control point: its frame
/// (source, isocentre, angles), its field's area and outlines, its beam's-eye view as the viewer
/// sets it (`Camera3D::beam_eye` at `bev_half_mm`, or `envelope_half_mm` of its spots for an ion
/// beam) on a canvas of `SIZE`, with every drawn vertex (aperture, each layer of a dual-layer MLC,
/// applicator, insert) and the spots of its first energy layer as patient points and their
/// projections, the next layer's energy, spot count and weights, and its 2D axis on the axial CT image
/// through the isocentre (toward the source, `source_direction` of `Beam::table_top`: its unit
/// direction in the image, x right and y down, its angle in degrees and whether it is oblique).
fn extended_plans_table(
    stack: &ImageStack,
    files: &RtFiles,
) -> Result<Value, Box<dyn std::error::Error>> {
    use oxideviewer_core::rtplan::{Field, envelope, field, source_direction};
    use oxideviewer_core::vrt::envelope_half_mm;
    let size = (f64::from(SIZE.0), f64::from(SIZE.1));
    let mut out = Map::new();
    for (bytes, series) in files.plans.iter().zip(&files.plan_series) {
        let Some(series) = series.filter(|s| EXTENDED_PLAN_SERIES.contains(s)) else {
            continue;
        };
        let plan = decode_rtplan(bytes)?;
        let mut beams = Vec::new();
        for beam in &plan.beams {
            let name = beam.display_name();
            let frame = beam_frame(&plan, beam, 0).map_err(|e| format!("{name}: {e:?}"))?;
            let iso = frame.isocenter;
            let axes = &frame.axes;
            let at_b = |[x, y]: [f64; 2]| iso + axes.x.scale(x) + axes.y.scale(y);
            let at_g = |x: f64, y: f64| iso + axes.gantry_x.scale(x) + axes.gantry_y.scale(y);
            let fielded = field(beam, 0).ok();
            let aperture = fielded.as_ref().map(Field::aperture);
            let ion = beam.ion_beam.as_ref().filter(|_| beam.ion);
            let half = match ion {
                Some(ion) => envelope_half_mm(&envelope(ion)),
                None => bev_half_mm(&frame, aperture),
            };
            let camera = Camera3D::beam_eye(&frame, half, size);
            let rings = |rings: &[Vec<[f64; 2]>]| -> Value {
                json!(
                    rings
                        .iter()
                        .map(|r| r
                            .iter()
                            .map(|&v| projected(&camera, at_b(v)))
                            .collect::<Vec<_>>())
                        .collect::<Vec<_>>()
                )
            };
            let mut b = json!({
                "number": beam.number,
                "name": name,
                "radiation": beam.radiation.trim(),
                "source": [frame.source.x, frame.source.y, frame.source.z],
                "isocenter": [iso.x, iso.y, iso.z],
                "sad": frame.sad,
                "angles": {
                    "gantry": frame.gantry,
                    "collimator": frame.collimator,
                    "couch": frame.couch,
                    "pitch": frame.pitch,
                    "roll": frame.roll,
                },
                "bev": {
                    "eye": camera.eye.map(|e| [e.x, e.y, e.z]),
                    "target": [camera.target.x, camera.target.y, camera.target.z],
                    "halfMm": half,
                    "scale": camera.scale,
                    "labels": orientation_labels(&camera),
                },
            });
            if let Some(a) = aperture {
                b["areaMm2"] = json!(round3(a.area_mm2));
                b["outlineVertices"] = json!(a.outlines.iter().map(Vec::len).sum::<usize>());
                b["aperture"] = rings(&a.outlines);
                if a.jaws {
                    let [x1, x2, y1, y2] = a.rect;
                    b["jaws"] = rings(&[vec![[x1, y1], [x2, y1], [x2, y2], [x1, y2]]]);
                }
                if !a.layers.is_empty() {
                    b["layers"] = json!(
                        a.layers
                            .iter()
                            .map(|l| json!({
                                "layer": l.layer,
                                "outlines": rings(&l.outlines),
                                "vertices": l.outlines.iter().map(Vec::len).sum::<usize>(),
                            }))
                            .collect::<Vec<_>>()
                    );
                }
            }
            if let Some(Field::Electron(e)) = &fielded {
                b["applicator"] = rings(std::slice::from_ref(&e.applicator));
                b["inserts"] = rings(&e.inserts);
            }
            if let Some(Field::Applicator(f)) = &fielded {
                b["applicator"] = rings(std::slice::from_ref(&f.applicator));
            }
            if let Some(ion) = ion {
                let layer = |k: usize| ion.layers.get(k);
                let first = layer(0).ok_or_else(|| format!("{name}: no energy layer"))?;
                let spots: Vec<Value> = first
                    .spots
                    .iter()
                    .map(|s| {
                        let mut p = projected(&camera, at_g(s.x, s.y));
                        p["x"] = json!(s.x);
                        p["y"] = json!(s.y);
                        p["weight"] = json!(s.weight);
                        p
                    })
                    .collect();
                let largest = ion
                    .spots()
                    .map(|s| s.weight)
                    .filter(|w| w.is_finite())
                    .fold(0.0f64, f64::max);
                b["ion"] = json!({
                    "layers": ion.layers.len(),
                    "spots": ion.spots().count(),
                    "largestWeight": largest,
                    "envelopeVertices": envelope(ion).len(),
                    "energies": ion.layers.iter().map(|l| l.energy_mev).collect::<Vec<_>>(),
                    "layer1": {
                        "energyMev": first.energy_mev,
                        "controlPoints": first.control_points,
                        "spotCount": first.spot_count,
                        "spots": spots,
                    },
                    "layer2": layer(1).map(|l| json!({
                        "energyMev": l.energy_mev,
                        "controlPoints": l.control_points,
                        "spotCount": l.spot_count,
                        "weights": l.spots.iter().map(|s| s.weight).collect::<Vec<_>>(),
                    })),
                });
            }
            // The 2D axis on the axial image through the isocentre.
            if let Some(position) = plan.position_of(beam) {
                let gantry = beam.gantry_start.unwrap_or(0.0);
                let image = (0..stack.len())
                    .filter_map(|i| stack.plane(i).map(|p| (i, p)))
                    .min_by(|(_, a), (_, b)| {
                        let d = |p: &oxideviewer_core::geometry::ImagePlane| {
                            (p.position - iso).dot(p.normal()).abs()
                        };
                        d(a).total_cmp(&d(b))
                    });
                if let (Some(d), Some((slice, plane))) =
                    (source_direction(position, gantry, beam.table_top()), image)
                {
                    let (u, w) = (d.dot(plane.row_cosines), d.dot(plane.col_cosines));
                    let n = (u * u + w * w).sqrt();
                    b["axis2d"] = json!({
                        "slice": slice,
                        "towardSource": [d.x, d.y, d.z],
                        "screen": [u / n, w / n],
                        "angleDeg": (w / n).atan2(u / n).to_degrees(),
                        "oblique": d.dot(plane.normal()).abs() > IN_PLANE_SIN,
                    });
                }
            }
            beams.push(b);
        }
        out.insert(
            series.to_string(),
            json!({ "series": series, "label": plan.label, "beams": beams }),
        );
    }
    Ok(Value::Object(out))
}

/// The `mr` object: `H` of the MR `stack` and its MR presets' pixels and pick.
fn mr_table(
    description: &str,
    stack: &ImageStack,
    pixels: &HashMap<String, Vec<u8>>,
) -> Result<Value, Box<dyn std::error::Error>> {
    let frames = modality_frames(stack, pixels);
    let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
    let budget = usize::try_from(VRT_BUDGET_VOXELS * 4)?;
    let volume = Volume::from_stack(stack, &refs, budget)?;
    let h = reference_intensity(volume.values()).ok_or("an MR without signal")?;
    let size = (f64::from(MR_SIZE.0), f64::from(MR_SIZE.1));
    let camera = Camera3D::view(View::Anterior, &volume, size);
    let project = |p: [f64; 3]| camera.project(Vec3::new(p[0], p[1], p[2]), size);
    let pixel_of = |p: [f64; 3]| {
        let (x, y, _) = project(p);
        (x.floor() as u32, y.floor() as u32)
    };
    let mut points = Map::new();
    for (name, p) in MR_POINTS {
        let (x, y) = pixel_of(p);
        points.insert(name.into(), json!({ "at": p, "pixel": [x, y] }));
    }
    let central = MR_POINTS[0].1;
    let mut by_preset = Map::new();
    for preset in presets_for(Modality3d::Mr) {
        let scaled = preset.scaled(h);
        let mut params = RenderParams::for_preset(&scaled, &volume, STEP_MM);
        params.jitter = false;
        let mut values = Map::new();
        for (name, p) in MR_POINTS {
            let (x, y) = pixel_of(p);
            let rgba = raycast_pixel(&volume, &camera, &params, MR_SIZE, x, y);
            values.insert(name.into(), json!(rgba));
        }
        let (x, y, _) = project(central);
        let hit = pick(&volume, &camera, &params, MR_SIZE, (x, y));
        values.insert(
            "pick".into(),
            json!(hit.map(|h| [round2(h.x), round2(h.y), round2(h.z)])),
        );
        by_preset.insert(preset.id.into(), Value::Object(values));
    }
    Ok(json!({
        "series": description,
        "reference": h,
        "dims": [volume.cols, volume.rows, volume.slices],
        "spacing": [volume.col_spacing, volume.row_spacing, volume.slice_spacing],
        "size": [MR_SIZE.0, MR_SIZE.1],
        "view": "Anterior",
        "camera": camera,
        "stepMm": STEP_MM,
        "jitter": false,
        "opacityScale": 1.0,
        "shift": 0.0,
        "points": points,
        "presets": by_preset,
    }))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let with_pet = args.iter().any(|a| a == "--pet");
    let with_rt = args.iter().any(|a| a == "--rt");
    let with_plan = args.iter().any(|a| a == "--plan");
    let with_mr = args.iter().any(|a| a == "--mr");
    let dir = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .ok_or("usage: vrt_dump <dir> [--pet] [--rt] [--plan] [--mr]")?;
    let mut paths: Vec<_> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "dcm"))
        .collect();
    paths.sort();
    let mut series: BTreeMap<String, Series> = Default::default();
    let mut pet_series: BTreeMap<String, Series> = Default::default();
    let mut mr_series: BTreeMap<String, Series> = Default::default();
    let mut rt_files = RtFiles::default();
    let mut pixels = HashMap::new();
    for path in paths {
        let bytes = std::fs::read(&path)?;
        let obj = dicom_object::from_reader(&bytes[128..])?;
        let ds = DicomJson::from_value(to_json(&obj))?;
        let modality = ds.str(tags::MODALITY);
        let modality = modality.as_deref().map(str::trim);
        let description = ds.str(tags::SERIES_DESCRIPTION).unwrap_or_default();
        // RTSTRUCT and SEG files with `--rt` only, RTPLAN files with `--rt` or `--plan`.
        if modality == Some("RTPLAN") && (with_rt || with_plan) {
            rt_files.plans.push(bytes);
            rt_files.plan_series.push(ds.i32(tags::SERIES_NUMBER));
            continue;
        }
        if with_rt {
            match modality {
                Some("RTSTRUCT") => {
                    rt_files.structures.push(bytes);
                    continue;
                }
                Some("SEG") => {
                    rt_files.segs.push((description, bytes));
                    continue;
                }
                _ => {}
            }
        }
        let ct = modality == Some("CT");
        // PT images (`pet::is_pet`) with `--pet`, RT Dose instances with `--rt` only.
        let pet = with_pet && modality == Some("PT");
        let dose = with_rt && modality == Some("RTDOSE");
        // MR images with `--mr`.
        let mr = with_mr && modality == Some("MR");
        if !(ct || pet || dose || mr) {
            continue;
        }
        let meta = InstanceMeta::from_json(&ds)?;
        if meta.pixel.is_none() {
            continue;
        }
        let data = obj.element(tags::PIXEL_DATA)?.to_bytes()?.to_vec();
        pixels.insert(meta.sop_instance_uid.clone(), data);
        if dose {
            rt_files.doses.push(meta);
            continue;
        }
        let target = if ct {
            &mut series
        } else if mr {
            &mut mr_series
        } else {
            &mut pet_series
        };
        target
            .entry(meta.series_uid.clone())
            .or_insert_with(|| (description, Vec::new()))
            .1
            .push(meta);
    }
    let (description, stack) = largest(series).ok_or("no CT image in the folder")?;
    let frames = modality_frames(&stack, &pixels);
    let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
    let budget = usize::try_from(VRT_BUDGET_VOXELS * 4)?;
    let volume = Volume::from_stack(&stack, &refs, budget)?;

    let size = (f64::from(SIZE.0), f64::from(SIZE.1));
    let camera = Camera3D::view(View::Anterior, &volume, size);
    let project = |p: [f64; 3]| camera.project(Vec3::new(p[0], p[1], p[2]), size);
    let pixel_of = |p: [f64; 3]| {
        let (x, y, _) = project(p);
        (x.floor() as u32, y.floor() as u32)
    };
    let rgba = |params: &RenderParams, p: [f64; 3]| {
        let (x, y) = pixel_of(p);
        raycast_pixel(&volume, &camera, params, SIZE, x, y)
    };
    // Per-channel range over the 5 × 5 pixels around a point's pixel: how much a sub-pixel
    // shift or another jitter may change the value (the phantom's surfaces are voxel steps).
    let neighbourhood = |params: &RenderParams, p: [f64; 3]| {
        let (x, y) = pixel_of(p);
        let (mut lo, mut hi) = ([u8::MAX; 4], [0u8; 4]);
        for py in y.saturating_sub(2)..=y + 2 {
            for px in x.saturating_sub(2)..=x + 2 {
                let c = raycast_pixel(&volume, &camera, params, SIZE, px, py);
                for k in 0..4 {
                    (lo[k], hi[k]) = (lo[k].min(c[k]), hi[k].max(c[k]));
                }
            }
        }
        [lo, hi]
    };
    let mut points = Map::new();
    for (name, p) in POINTS {
        let (x, y) = pixel_of(p);
        points.insert(name.into(), json!({ "at": p, "pixel": [x, y] }));
    }
    let bone_point = POINTS[0].1;
    let mut by_preset = Map::new();
    for preset in presets() {
        let params = RenderParams::for_preset(&preset, &volume, STEP_MM);
        let mut values = Map::new();
        let mut spread = Map::new();
        for (name, p) in POINTS {
            values.insert(name.into(), json!(rgba(&params, p)));
            spread.insert(name.into(), json!(neighbourhood(&params, p)));
        }
        values.insert("spread".into(), Value::Object(spread));
        let (x, y, _) = project(bone_point);
        let hit = pick(&volume, &camera, &params, SIZE, (x, y));
        values.insert(
            "pick".into(),
            json!(hit.map(|h| [round2(h.x), round2(h.y), round2(h.z)])),
        );
        by_preset.insert(preset.id.into(), Value::Object(values));
    }

    // The cropped rows of the seed table; crops in mm from the edge of voxel 0.
    let preset = |id: &str| presets().into_iter().find(|p| p.id == id).expect("preset");
    let edge_y = volume.origin.y - volume.row_spacing / 2.0;
    let mut minip = RenderParams::for_preset(&preset("minip"), &volume, STEP_MM);
    let mut crops = Map::new();
    for (name, y0, y1) in [("minipY100", -100.0, 100.0), ("minipY90", -90.0, 90.0)] {
        (minip.crop.min[1], minip.crop.max[1]) = (y0 - edge_y, y1 - edge_y);
        crops.insert(
            name.into(),
            json!({
                "crop": { "axis": 1, "min": minip.crop.min[1], "max": minip.crop.max[1] },
                "sphereMinus500": rgba(&minip, POINTS[2].1),
            }),
        );
    }
    let mut bone = RenderParams::for_preset(&preset("bone"), &volume, STEP_MM);
    bone.crop.max[0] = 30.0;
    crops.insert(
        "boneXMax30".into(),
        json!({
            "crop": { "axis": 0, "min": 0.0, "max": 30.0 },
            "sphere1000": rgba(&bone, bone_point),
        }),
    );

    let mut out = json!({
        "series": description,
        "dims": [volume.cols, volume.rows, volume.slices],
        "spacing": [volume.col_spacing, volume.row_spacing, volume.slice_spacing],
        "size": [SIZE.0, SIZE.1],
        "view": "Anterior",
        "camera": camera,
        "stepMm": STEP_MM,
        "jitter": true,
        "lutSize": oxideviewer_core::vrt::LUT_SIZE,
        "opacityScale": 1.0,
        "shiftHu": 0.0,
        "points": points,
        "presets": by_preset,
        "crops": crops,
    });
    if with_pet {
        let (pet_description, pet_stack) =
            largest(pet_series).ok_or("no PET image in the folder")?;
        out["pet"] = pet_table(&volume, &pet_description, &pet_stack, &pixels)?;
    }
    if with_rt {
        let (rt, dose) = rt_tables(&volume, &stack, &rt_files, &pixels)?;
        out["rt"] = rt;
        out["dose"] = dose;
    }
    if with_plan {
        out["plan"] = plan_table(&volume, &rt_files)?;
        if rt_files
            .plan_series
            .iter()
            .any(|s| s.is_some_and(|s| EXTENDED_PLAN_SERIES.contains(&s)))
        {
            out["extendedPlans"] = extended_plans_table(&stack, &rt_files)?;
        }
    }
    if with_mr {
        let (mr_description, mr_stack) = largest(mr_series).ok_or("no MR image in the folder")?;
        out["mr"] = mr_table(&mr_description, &mr_stack, &pixels)?;
    }
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}
