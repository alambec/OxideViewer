//! How the fields of a plan cover its targets (`rtplan_dump --conformity <plan> <rtstruct>
//! <ct…>`), with the core's beam directions, then with the collimator and the table turned the
//! other way: the physical check of the beam directions on clinical plans (BF-16, task 7).
//! Shared with `crates/core/tests/rtplan_conformance.rs` and the seed's
//! `seed_fields_cover_their_targets` (`tools/seed/tests/rtplan_dump.rs`), which include this
//! file.
//!
//! - Fields: every TREATMENT photon beam with an MLC whose gantry, collimator and table do not
//!   move (a 3D-CRT field, a step-and-shoot or sliding-window IMRT field: its aperture is the
//!   union of the apertures of all its control points, `rtplan::aperture`, in the isocentre
//!   plane, frame b); arcs and setup fields are left out, said.
//! - Targets: the closed structures named `PTV*`, `CTV*` or `GTV*` (case aside) and those a
//!   TARGET dose reference names by its ROI; without either, the structure whose name is the
//!   description of a TARGET dose reference (said).
//! - Projection: each target as the core models it (`StructureGeometry::build`: the even-odd
//!   region of each contoured plane, a slab one slice of the CT thick, or the median gap of the
//!   structure set's planes without a CT of two slices) projected in perspective from the source
//!   onto the isocentre plane (`BeamFrame`: source, isocentre, X_b, Y_b), exactly: the union
//!   (`zone::union_all`) of the projections of both faces of every slab and of its side faces
//!   (one quadrilateral per edge of each ring). Projecting the contour points alone would miss
//!   the slabs' thickness: a beam in the plane of the contours sees each of them edge-on, as a
//!   sliver. Cutting the target by planes across the axis (`rtstruct::section`) would only
//!   sample it.
//! - Per (field, target): the share of the target's projection the aperture covers, and the
//!   median over the projection's outline (sampled every `OUTLINE_STEP_MM`) of its signed
//!   distance to the aperture's edge (positive inside the aperture): the margin.
//! - Negative controls: the same with every gantry angle negated (fields whose gantry is not 0
//!   or 180°), then every collimator angle (fields whose collimator is not 0 or 180°), then every
//!   table angle (patient support and eccentric; fields whose table is not 0 or 180°).
//! - Beam doses: with an RT Dose of one beam (Dose Summation Type BEAM), the voxels of at least
//!   `DOSE_LEVEL` of that dose's maximum (the beam's own high-dose region, a field shape carried
//!   through the patient by the TPS) are a target too: the share of their centres the aperture
//!   holds seen from the source, and the same under the negative controls and under each other
//!   patient position (HFS, HFP, FFS, FFP): the only check of the patient positions, for plans
//!   without targets (Pinnacle « orientations »).

// Included by three crates, each using a part of it.
#![allow(dead_code)]

use dicom_dictionary_std::tags;
use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::rtplan::{Beam, BeamFrame, PlanClass, RtPlan, aperture, beam_frame};
use oxideviewer_core::rtstruct::{
    GeometryReference, RoiGeometry, RoiStatus, RtStruct, StructureGeometry, decode_rtstruct,
};
use oxideviewer_core::zone::{MultiPolygon, Point, Polygon, intersection, union_all};
use serde_json::{Value, json};

/// A target covered by a field: at least this share of its projection.
pub const COVERED: f64 = 0.95;
/// A target a field leaves out: at most this share.
pub const MISSED: f64 = 0.05;
/// Share of the (field, target) pairs that must be covered or left out (bimodal), fixed from
/// the data.
pub const BIMODAL_SHARE: f64 = 0.90;
/// Largest median margin of a field to the outermost target it covers (mm).
pub const MAX_MARGIN_MM: f64 = 15.0;
/// Mean coverage of the covered targets below which a negative control is a failure of the
/// turned sense: the plan tells the senses apart.
pub const NEGATIVE_BELOW: f64 = 0.80;
/// Spacing of the samples of a projection's outline for the margin (mm).
pub const OUTLINE_STEP_MM: f64 = 0.25;
/// Share of a beam dose's maximum from which its voxels make the beam's high-dose region (the
/// field's edge is its 50 % isodose).
pub const DOSE_LEVEL: f64 = 0.5;
/// Share of the high-dose voxels the aperture must hold with the core's senses.
pub const DOSE_INSIDE: f64 = 0.98;
/// Share below which a negative control (or another patient position) of the dose check is
/// told apart: the asymmetric fields of Pinnacle « orientations » keep up to 83 % of their
/// high-dose voxels when mirrored, 99 % or more with the core's senses.
pub const DOSE_NEGATIVE_BELOW: f64 = 0.90;
/// The patient positions tried by the dose check.
pub const POSITIONS: [&str; 4] = ["HFS", "HFP", "FFS", "FFP"];
/// Two angles closer than this are the same (degrees).
const SAME_ANGLE_DEG: f64 = 1e-3;
/// A point nearer the source than this (along the axis) is not projected (mm).
const MIN_DEPTH_MM: f64 = 1.0;

/// Which of the core's senses are turned the other way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Turned {
    pub gantry: bool,
    pub collimator: bool,
    pub table: bool,
}

impl Turned {
    pub const GANTRY: Turned = Turned {
        gantry: true,
        collimator: false,
        table: false,
    };
    pub const COLLIMATOR: Turned = Turned {
        gantry: false,
        collimator: true,
        table: false,
    };
    pub const TABLE: Turned = Turned {
        gantry: false,
        collimator: false,
        table: true,
    };
}

/// One field of the plan and what it covers.
#[derive(Debug, Clone)]
pub struct Field {
    pub number: Option<i32>,
    pub name: String,
    pub gantry: f64,
    pub collimator: f64,
    pub couch: f64,
    /// Why the field is left out of the check.
    pub left_out: Option<String>,
    /// Control points whose aperture is in the union, and its area (mm²).
    pub points: usize,
    pub aperture_mm2: f64,
    pub pairs: Vec<Pair>,
}

/// One (field, target) pair.
#[derive(Debug, Clone)]
pub struct Pair {
    pub target: String,
    /// Area of the target's projection (mm²), with the core's senses.
    pub area_mm2: f64,
    pub coverage: f64,
    pub margin_mm: f64,
    /// Coverage with the gantry turned the other way (fields whose gantry is turned).
    pub turned_gantry: Option<f64>,
    /// Coverage with the collimator turned the other way (fields whose collimator is turned).
    pub turned_collimator: Option<f64>,
    /// Coverage with the table turned the other way (fields whose table is turned).
    pub turned_table: Option<f64>,
}

impl Pair {
    pub fn covered(&self) -> bool {
        self.coverage >= COVERED
    }

    pub fn bimodal(&self) -> bool {
        self.coverage >= COVERED || self.coverage <= MISSED
    }
}

/// A target and why it is one.
#[derive(Debug, Clone)]
pub struct TargetInfo {
    pub number: i32,
    pub name: String,
    pub why: &'static str,
}

/// The high-dose region of one beam's RT Dose.
#[derive(Debug, Clone)]
pub struct BeamDose {
    pub beam: i32,
    /// Centres (LPS) of the voxels of at least `DOSE_LEVEL` of the maximum.
    pub points: Vec<Vec3>,
}

/// The dose check of one field.
#[derive(Debug, Clone)]
pub struct DoseField {
    pub number: i32,
    pub name: String,
    pub position: String,
    pub gantry: f64,
    pub collimator: f64,
    pub couch: f64,
    pub points: usize,
    /// Share of the high-dose voxels inside the aperture, with the core's senses.
    pub share: f64,
    pub turned_gantry: Option<f64>,
    pub turned_collimator: Option<f64>,
    pub turned_table: Option<f64>,
    /// The share under each other patient position.
    pub other_positions: Vec<(String, f64)>,
}

/// The check of one plan.
#[derive(Debug, Clone)]
pub struct Conformity {
    pub plan: String,
    pub structure_set: String,
    pub doses: Vec<DoseField>,
    pub spacing_mm: f64,
    pub spacing_from: &'static str,
    pub targets: Vec<TargetInfo>,
    pub fields: Vec<Field>,
}

/// The criteria of the check, from the pairs.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub pairs: usize,
    pub bimodal: usize,
    pub fields: usize,
    /// Fields that cover at least one target.
    pub covering_fields: usize,
    pub covered_pairs: usize,
    /// Largest, over the fields, of the smallest median margin of a field's covered targets
    /// (mm): nested targets (a GTV in its CTV in its PTV) have the margins of the outer ones
    /// added, the field conforms to the outermost.
    pub max_margin_mm: Option<f64>,
    /// (covered pairs of fields whose gantry is turned, their mean coverage before, after).
    pub turned_gantry: Option<(usize, f64, f64)>,
    /// The same for the collimator.
    pub turned_collimator: Option<(usize, f64, f64)>,
    /// The same for the table.
    pub turned_table: Option<(usize, f64, f64)>,
}

impl Summary {
    pub fn bimodal_share(&self) -> f64 {
        if self.pairs == 0 {
            0.0
        } else {
            self.bimodal as f64 / self.pairs as f64
        }
    }

    /// The criterion with the core's senses: bimodal pairs, every field covering a target,
    /// covered targets within the margin.
    pub fn passes(&self) -> bool {
        self.pairs > 0
            && self.bimodal_share() >= BIMODAL_SHARE
            && self.covering_fields == self.fields
            && self.max_margin_mm.is_some_and(|m| m <= MAX_MARGIN_MM)
    }

    /// Whether a negative control tells the turned sense apart (`None`: no field to turn).
    pub fn discriminates(control: Option<(usize, f64, f64)>) -> Option<bool> {
        control.map(|(n, _, after)| n > 0 && after < NEGATIVE_BELOW)
    }
}

impl Conformity {
    pub fn summary(&self) -> Summary {
        let fields: Vec<&Field> = self
            .fields
            .iter()
            .filter(|f| f.left_out.is_none())
            .collect();
        let pairs: Vec<&Pair> = fields.iter().flat_map(|f| &f.pairs).collect();
        let covered: Vec<&Pair> = pairs.iter().copied().filter(|p| p.covered()).collect();
        let control = |pick: fn(&Pair) -> Option<f64>| {
            let turned: Vec<(f64, f64)> = covered
                .iter()
                .filter_map(|p| pick(p).map(|after| (p.coverage, after)))
                .collect();
            (!turned.is_empty()).then(|| {
                let n = turned.len() as f64;
                (
                    turned.len(),
                    turned.iter().map(|t| t.0).sum::<f64>() / n,
                    turned.iter().map(|t| t.1).sum::<f64>() / n,
                )
            })
        };
        Summary {
            pairs: pairs.len(),
            bimodal: pairs.iter().filter(|p| p.bimodal()).count(),
            fields: fields.len(),
            covering_fields: fields
                .iter()
                .filter(|f| f.pairs.iter().any(Pair::covered))
                .count(),
            covered_pairs: covered.len(),
            max_margin_mm: fields
                .iter()
                .filter_map(|f| {
                    f.pairs
                        .iter()
                        .filter(|p| p.covered())
                        .map(|p| p.margin_mm)
                        .reduce(f64::min)
                })
                .reduce(f64::max),
            turned_gantry: control(|p| p.turned_gantry),
            turned_collimator: control(|p| p.turned_collimator),
            turned_table: control(|p| p.turned_table),
        }
    }

    pub fn to_json(&self) -> Value {
        let s = self.summary();
        let control = |c: Option<(usize, f64, f64)>| {
            c.map(|(pairs, before, after)| {
                json!({
                    "covered_pairs": pairs,
                    "mean_before": before,
                    "mean_after": after,
                    "discriminates": Summary::discriminates(c),
                })
            })
        };
        json!({
            "plan": self.plan,
            "structure_set": self.structure_set,
            "slab_spacing_mm": self.spacing_mm,
            "slab_spacing_from": self.spacing_from,
            "targets": self.targets.iter().map(|t| json!({
                "number": t.number, "name": t.name, "why": t.why,
            })).collect::<Vec<_>>(),
            "fields": self.fields.iter().map(|f| {
                let mut v = json!({
                    "number": f.number,
                    "name": f.name,
                    "gantry": f.gantry,
                    "collimator": f.collimator,
                    "couch": f.couch,
                });
                match &f.left_out {
                    Some(why) => v["left_out"] = json!(why),
                    None => {
                        v["points"] = json!(f.points);
                        v["aperture_mm2"] = json!(f.aperture_mm2);
                        v["pairs"] = f.pairs.iter().map(|p| json!({
                            "target": p.target,
                            "area_mm2": p.area_mm2,
                            "coverage": p.coverage,
                            "margin_mm": p.margin_mm,
                            "turned_gantry": p.turned_gantry,
                            "turned_collimator": p.turned_collimator,
                            "turned_table": p.turned_table,
                        })).collect();
                    }
                }
                v
            }).collect::<Vec<_>>(),
            "doses": self.doses.iter().map(|d| json!({
                "number": d.number,
                "name": d.name,
                "position": d.position,
                "gantry": d.gantry,
                "collimator": d.collimator,
                "couch": d.couch,
                "points": d.points,
                "share": d.share,
                "turned_gantry": d.turned_gantry,
                "turned_collimator": d.turned_collimator,
                "turned_table": d.turned_table,
                "other_positions": d.other_positions.iter()
                    .map(|(p, v)| (p.clone(), json!(v)))
                    .collect::<serde_json::Map<_, _>>(),
            })).collect::<Vec<_>>(),
            "summary": {
                "fields": s.fields,
                "covering_fields": s.covering_fields,
                "pairs": s.pairs,
                "bimodal": s.bimodal,
                "bimodal_share": s.bimodal_share(),
                "covered_pairs": s.covered_pairs,
                "max_margin_mm": s.max_margin_mm,
                "passes": s.passes(),
                "turned_gantry": control(s.turned_gantry),
                "turned_collimator": control(s.turned_collimator),
                "turned_table": control(s.turned_table),
                "thresholds": {
                    "covered": COVERED, "missed": MISSED, "bimodal_share": BIMODAL_SHARE,
                    "max_margin_mm": MAX_MARGIN_MM, "negative_below": NEGATIVE_BELOW,
                    "dose_level": DOSE_LEVEL, "dose_inside": DOSE_INSIDE,
                    "dose_negative_below": DOSE_NEGATIVE_BELOW,
                },
            },
        })
    }
}

/// An angle turned the other way, if it is one.
fn negated(angle: Option<f64>) -> Option<f64> {
    angle.map(|a| -a)
}

/// Whether turning `angle` the other way changes it (not 0 nor 180°).
fn turns(angle: f64) -> bool {
    let a = angle.rem_euclid(180.0);
    a > SAME_ANGLE_DEG && a < 180.0 - SAME_ANGLE_DEG
}

/// `beam` with the senses of `turned` the other way at every control point.
pub fn turned_beam(beam: &Beam, turned: Turned) -> Beam {
    let mut b = beam.clone();
    for cp in &mut b.points {
        if turned.gantry {
            cp.gantry = negated(cp.gantry);
        }
        if turned.collimator {
            cp.collimator = negated(cp.collimator);
        }
        if turned.table {
            cp.couch = negated(cp.couch);
            cp.eccentric = negated(cp.eccentric);
        }
    }
    if turned.gantry {
        b.gantry_start = negated(b.gantry_start);
        b.gantry_stop = negated(b.gantry_stop);
    }
    if turned.collimator {
        b.collimator = negated(b.collimator);
    }
    if turned.table {
        b.couch = negated(b.couch);
    }
    b
}

/// Why a beam is not a field of the check, or its (gantry, collimator, table) angles.
fn static_field(beam: &Beam) -> Result<(f64, f64, f64), String> {
    if beam.ion || !beam.radiation.trim().eq_ignore_ascii_case("PHOTON") {
        return Err(format!("not a photon beam ({})", beam.radiation.trim()));
    }
    if !beam.delivery.trim().is_empty() && !beam.delivery.trim().eq_ignore_ascii_case("TREATMENT") {
        return Err(format!("{} beam", beam.delivery.trim()));
    }
    if !beam.devices.iter().any(|d| d.kind.is_mlc()) {
        return Err("no MLC".into());
    }
    let first = beam.points.first().ok_or("no control point")?;
    let same = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() <= SAME_ANGLE_DEG,
        (a, b) => a.is_none() && b.is_none(),
    };
    for cp in &beam.points {
        if !same(cp.gantry, first.gantry) {
            return Err("arc (the gantry moves)".into());
        }
        if !same(cp.collimator, first.collimator) || !same(cp.couch, first.couch) {
            return Err("the collimator or the table moves".into());
        }
    }
    Ok((
        first.gantry.unwrap_or(0.0),
        first.collimator.unwrap_or(0.0),
        first.couch.unwrap_or(0.0) + first.eccentric.unwrap_or(0.0),
    ))
}

/// The union of the apertures of every control point of `beam` (frame b, isocentre plane), and
/// the number of points that have one.
fn union_aperture(beam: &Beam) -> (MultiPolygon, usize) {
    let mut parts = Vec::new();
    let mut points = 0;
    for k in 0..beam.points.len() {
        if let Ok(a) = aperture(beam, k) {
            points += 1;
            parts.extend(a.outlines.iter().map(|ring| Polygon {
                exterior: ring.iter().map(|p| (p[0], p[1])).collect(),
                holes: Vec::new(),
            }));
        }
    }
    (union_all(parts), points)
}

/// Where `p` (LPS) is seen from the source of `f` on the isocentre plane (frame b), `None` at
/// or behind the source.
pub fn project(f: &BeamFrame, p: Vec3) -> Option<Point> {
    let depth = (f.source - p).dot(f.axes.z);
    if depth < MIN_DEPTH_MM {
        return None;
    }
    let q = f.source + (p - f.source).scale(f.sad / depth);
    let r = q - f.isocenter;
    Some((r.dot(f.axes.x), r.dot(f.axes.y)))
}

/// The perspective projection of a target as the core models it (module documentation);
/// `None` if a point is at or behind the source.
pub fn project_target(f: &BeamFrame, roi: &RoiGeometry) -> Option<MultiPolygon> {
    let mut parts = Vec::new();
    for plane in &roi.planes {
        let shift = plane.normal.scale(plane.half_thickness);
        for poly in &plane.region.0 {
            let rings: Vec<&Vec<Point>> =
                std::iter::once(&poly.exterior).chain(&poly.holes).collect();
            let mut faces = [Vec::new(), Vec::new()];
            for ring in rings {
                let world: Vec<Vec3> = ring.iter().map(|&p| plane.to_world(p)).collect();
                let low: Vec<Point> = world
                    .iter()
                    .map(|&w| project(f, w - shift))
                    .collect::<Option<_>>()?;
                let high: Vec<Point> = world
                    .iter()
                    .map(|&w| project(f, w + shift))
                    .collect::<Option<_>>()?;
                let n = ring.len();
                for i in 0..n {
                    let j = (i + 1) % n;
                    parts.push(Polygon {
                        exterior: vec![low[i], low[j], high[j], high[i]],
                        holes: Vec::new(),
                    });
                }
                faces[0].push(low);
                faces[1].push(high);
            }
            for mut rings in faces {
                let exterior = rings.remove(0);
                parts.push(Polygon {
                    exterior,
                    holes: rings,
                });
            }
        }
    }
    Some(union_all(parts))
}

fn distance_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// Every ring of a multipolygon (exteriors and holes).
fn rings(m: &MultiPolygon) -> impl Iterator<Item = &Vec<Point>> {
    m.0.iter()
        .flat_map(|p| std::iter::once(&p.exterior).chain(&p.holes))
}

/// The median signed distance (positive inside the aperture) from the outline of `target` to
/// the edge of `aperture`.
pub fn median_margin(target: &MultiPolygon, aperture: &MultiPolygon) -> f64 {
    let edges: Vec<(Point, Point)> = rings(aperture)
        .flat_map(|r| (0..r.len()).map(move |i| (r[i], r[(i + 1) % r.len()])))
        .collect();
    let mut margins = Vec::new();
    for ring in target.0.iter().map(|p| &p.exterior) {
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            let steps = ((a.0 - b.0).hypot(a.1 - b.1) / OUTLINE_STEP_MM)
                .ceil()
                .max(1.0) as usize;
            for s in 0..steps {
                let t = s as f64 / steps as f64;
                let p = (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
                let d = edges
                    .iter()
                    .map(|&(u, v)| distance_to_segment(p, u, v))
                    .fold(f64::INFINITY, f64::min);
                margins.push(if aperture.contains(p) { d } else { -d });
            }
        }
    }
    if margins.is_empty() {
        return f64::NAN;
    }
    margins.sort_by(f64::total_cmp);
    let n = margins.len();
    if n % 2 == 1 {
        margins[n / 2]
    } else {
        (margins[n / 2 - 1] + margins[n / 2]) / 2.0
    }
}

/// The share of `target` that `aperture` (disjoint parts) covers.
pub fn coverage(target: &MultiPolygon, aperture: &MultiPolygon) -> f64 {
    let area = target.area();
    if area <= 0.0 {
        return f64::NAN;
    }
    let covered: f64 = aperture
        .0
        .iter()
        .map(|part| intersection(target, part).area())
        .sum();
    covered / area
}

/// The targets of a plan among the structures (module documentation), or the structures
/// `named`.
fn targets(
    plan: &RtPlan,
    geometry: &StructureGeometry,
    named: Option<&[String]>,
) -> Vec<(TargetInfo, RoiGeometry)> {
    let usable = |r: &&RoiGeometry| r.status == RoiStatus::Shown && !r.planes.is_empty();
    let referenced: Vec<i32> = plan
        .dose_references
        .iter()
        .filter(|d| d.kind.trim().eq_ignore_ascii_case("TARGET"))
        .filter_map(|d| d.referenced_roi)
        .collect();
    let mut out: Vec<(TargetInfo, RoiGeometry)> = geometry
        .rois
        .iter()
        .filter(usable)
        .filter_map(|r| {
            let upper = r.name.trim().to_ascii_uppercase();
            let why = if let Some(names) = named {
                if !names
                    .iter()
                    .any(|n| n.trim().eq_ignore_ascii_case(r.name.trim()))
                {
                    return None;
                }
                "given"
            } else if ["PTV", "CTV", "GTV"].iter().any(|p| upper.starts_with(p)) {
                "name"
            } else if referenced.contains(&r.number) {
                "dose reference"
            } else {
                return None;
            };
            Some((
                TargetInfo {
                    number: r.number,
                    name: r.name.clone(),
                    why,
                },
                r.clone(),
            ))
        })
        .collect();
    if out.is_empty() && named.is_none() {
        for d in plan
            .dose_references
            .iter()
            .filter(|d| d.kind.trim().eq_ignore_ascii_case("TARGET"))
        {
            let wanted = d.description.trim();
            if let Some(r) = geometry
                .rois
                .iter()
                .filter(usable)
                .find(|r| !wanted.is_empty() && r.name.trim().eq_ignore_ascii_case(wanted))
                && !out.iter().any(|(t, _)| t.number == r.number)
            {
                out.push((
                    TargetInfo {
                        number: r.number,
                        name: r.name.clone(),
                        why: "dose reference description",
                    },
                    r.clone(),
                ));
            }
        }
    }
    out
}

/// The slab spacing of the structures: the CT's, else the median gap between the distinct
/// contoured planes of the structure set (`None` without two planes).
fn contour_spacing(geometry: &StructureGeometry) -> Option<f64> {
    let mut offsets: Vec<f64> = geometry
        .rois
        .iter()
        .flat_map(|r| r.planes.iter().map(|p| p.offset))
        .collect();
    offsets.sort_by(f64::total_cmp);
    offsets.dedup_by(|b, a| (*b - *a).abs() <= 0.05);
    let mut gaps: Vec<f64> = offsets.windows(2).map(|w| w[1] - w[0]).collect();
    gaps.sort_by(f64::total_cmp);
    gaps.get(gaps.len() / 2).copied()
}

/// The coverage of `target` by `aperture` from the frame of `beam` turned by `turned`.
fn turned_coverage(
    plan: &RtPlan,
    beam: &Beam,
    turned: Turned,
    roi: &RoiGeometry,
    aperture: &MultiPolygon,
) -> Option<f64> {
    let beam = turned_beam(beam, turned);
    let frame = beam_frame(plan, &beam, 0).ok()?;
    Some(coverage(&project_target(&frame, roi)?, aperture))
}

/// The share of `points` (LPS) that `aperture` holds seen from the source of `frame`.
fn share_inside(frame: &BeamFrame, points: &[Vec3], aperture: &MultiPolygon) -> f64 {
    let inside = points
        .iter()
        .filter(|&&p| project(frame, p).is_some_and(|q| aperture.contains(q)))
        .count();
    inside as f64 / points.len().max(1) as f64
}

/// The dose check of the static fields of `plan` that have a beam dose among `doses`.
pub fn dose_fields(plan: &RtPlan, doses: &[BeamDose]) -> Vec<DoseField> {
    let mut out = Vec::new();
    for beam in &plan.beams {
        let Some(dose) = doses.iter().find(|d| Some(d.beam) == beam.number) else {
            continue;
        };
        let Ok((gantry, collimator, couch)) = static_field(beam) else {
            continue;
        };
        let Ok(frame) = beam_frame(plan, beam, 0) else {
            continue;
        };
        let (aperture, _) = union_aperture(beam);
        if aperture.is_empty() || dose.points.is_empty() {
            continue;
        }
        let turned = |turn: bool, t: Turned| {
            turn.then(|| {
                beam_frame(plan, &turned_beam(beam, t), 0)
                    .ok()
                    .map(|f| share_inside(&f, &dose.points, &aperture))
            })
            .flatten()
        };
        let position = plan.position_of(beam).unwrap_or_default().trim().to_owned();
        let other_positions = POSITIONS
            .iter()
            .filter(|p| **p != position)
            .filter_map(|p| {
                let mut other = plan.clone();
                for setup in &mut other.patient_setups {
                    setup.position = (*p).to_owned();
                }
                let f = beam_frame(&other, beam, 0).ok()?;
                Some(((*p).to_owned(), share_inside(&f, &dose.points, &aperture)))
            })
            .collect();
        out.push(DoseField {
            number: dose.beam,
            name: beam.name.clone(),
            position,
            gantry,
            collimator,
            couch,
            points: dose.points.len(),
            share: share_inside(&frame, &dose.points, &aperture),
            turned_gantry: turned(turns(gantry), Turned::GANTRY),
            turned_collimator: turned(turns(collimator), Turned::COLLIMATOR),
            turned_table: turned(turns(couch), Turned::TABLE),
            other_positions,
        });
    }
    out
}

/// The high-dose region of an RT Dose of one beam (Part 10, native pixel data), `None` for
/// another dose or one this check does not read.
pub fn read_beam_dose(bytes: &[u8]) -> Option<BeamDose> {
    let obj = dicom_object::from_reader(bytes.get(128..)?).ok()?;
    let text = |tag| {
        obj.element(tag)
            .ok()
            .and_then(|e| e.to_str().ok())
            .map(|v| v.trim_end_matches('\0').trim().to_string())
    };
    let floats = |tag| {
        obj.element(tag)
            .ok()
            .and_then(|e| e.to_multi_float64().ok())
    };
    let int = |tag| obj.element(tag).ok().and_then(|e| e.to_int::<i64>().ok());
    if text(tags::MODALITY).as_deref() != Some("RTDOSE")
        || !text(tags::DOSE_SUMMATION_TYPE)?.eq_ignore_ascii_case("BEAM")
    {
        return None;
    }
    let beam = obj
        .element(tags::REFERENCED_RT_PLAN_SEQUENCE)
        .ok()?
        .items()?
        .first()?
        .element(tags::REFERENCED_FRACTION_GROUP_SEQUENCE)
        .ok()?
        .items()?
        .first()?
        .element(tags::REFERENCED_BEAM_SEQUENCE)
        .ok()?
        .items()?
        .first()?
        .element(tags::REFERENCED_BEAM_NUMBER)
        .ok()?
        .to_int::<i32>()
        .ok()?;
    let (rows, cols) = (int(tags::ROWS)? as usize, int(tags::COLUMNS)? as usize);
    let frames = text(tags::NUMBER_OF_FRAMES)
        .and_then(|v| v.parse().ok())
        .unwrap_or(1usize);
    let origin = Vec3::from_slice(&floats(tags::IMAGE_POSITION_PATIENT)?)?;
    let o = floats(tags::IMAGE_ORIENTATION_PATIENT)?;
    let spacing = floats(tags::PIXEL_SPACING)?;
    let offsets = floats(tags::GRID_FRAME_OFFSET_VECTOR)?;
    if o.len() != 6 || spacing.len() != 2 || offsets.len() != frames {
        return None;
    }
    let (row_dir, col_dir) = (Vec3::new(o[0], o[1], o[2]), Vec3::new(o[3], o[4], o[5]));
    let normal = row_dir.cross(col_dir).normalized();
    let bits = int(tags::BITS_ALLOCATED)?;
    let data = obj.element(tags::PIXEL_DATA).ok()?.to_bytes().ok()?;
    let n = rows * cols * frames;
    let values: Vec<f64> = match bits {
        16 if data.len() >= 2 * n => data
            .as_chunks::<2>()
            .0
            .iter()
            .take(n)
            .map(|&c| f64::from(u16::from_le_bytes(c)))
            .collect(),
        32 if data.len() >= 4 * n => data
            .as_chunks::<4>()
            .0
            .iter()
            .take(n)
            .map(|&c| f64::from(u32::from_le_bytes(c)))
            .collect(),
        _ => return None,
    };
    let max = values.iter().copied().fold(0.0, f64::max);
    if max <= 0.0 {
        return None;
    }
    // Relative offsets (the first one 0) along the normal; absolute ones are z of an axial grid.
    let relative = offsets[0] == 0.0;
    let mut points = Vec::new();
    for (k, &offset) in offsets.iter().enumerate() {
        let plane = if relative {
            origin + normal.scale(offset)
        } else {
            Vec3::new(origin.x, origin.y, offset)
        };
        for r in 0..rows {
            for c in 0..cols {
                if values[(k * rows + r) * cols + c] >= DOSE_LEVEL * max {
                    points.push(
                        plane
                            + row_dir.scale(c as f64 * spacing[1])
                            + col_dir.scale(r as f64 * spacing[0]),
                    );
                }
            }
        }
    }
    Some(BeamDose { beam, points })
}

/// The check of `plan` on the structures of `rt`, the CT (normal, spacing) in `reference`, and
/// on the beam doses `doses`.
pub fn conformity(
    plan: &RtPlan,
    rt: Option<&RtStruct>,
    ct: &GeometryReference,
    doses: &[BeamDose],
    named: Option<&[String]>,
) -> Conformity {
    let empty = RtStruct::default();
    let rt = rt.unwrap_or(&empty);
    let mut reference = GeometryReference {
        frame_of_reference_uid: plan.frame_of_reference_uid.clone(),
        normal: ct.normal,
        spacing: ct.spacing,
    };
    let mut spacing_from = "ct";
    if reference.spacing.is_none() {
        let first = StructureGeometry::build(rt, &reference);
        reference.spacing = contour_spacing(&first);
        spacing_from = "contours";
    }
    let geometry = StructureGeometry::build(rt, &reference);
    let targets = targets(plan, &geometry, named);
    let fields = plan
        .beams
        .iter()
        .map(|beam| {
            let mut field = Field {
                number: beam.number,
                name: beam.name.clone(),
                gantry: beam.gantry_start.unwrap_or(f64::NAN),
                collimator: beam.collimator.unwrap_or(0.0),
                couch: beam.couch.unwrap_or(0.0),
                left_out: None,
                points: 0,
                aperture_mm2: 0.0,
                pairs: Vec::new(),
            };
            let (gantry, collimator, couch) = match static_field(beam) {
                Ok(angles) => angles,
                Err(why) => {
                    field.left_out = Some(why);
                    return field;
                }
            };
            (field.gantry, field.collimator, field.couch) = (gantry, collimator, couch);
            let frame = match beam_frame(plan, beam, 0) {
                Ok(f) => f,
                Err(why) => {
                    field.left_out = Some(format!("no frame: {why:?}"));
                    return field;
                }
            };
            let (aperture, points) = union_aperture(beam);
            if aperture.is_empty() {
                field.left_out = Some("no aperture".into());
                return field;
            }
            field.points = points;
            field.aperture_mm2 = aperture.area();
            for (info, roi) in &targets {
                let Some(projection) = project_target(&frame, roi) else {
                    continue;
                };
                let turned = |turn: bool, t: Turned| {
                    turn.then(|| turned_coverage(plan, beam, t, roi, &aperture))
                        .flatten()
                };
                field.pairs.push(Pair {
                    target: info.name.clone(),
                    area_mm2: projection.area(),
                    coverage: coverage(&projection, &aperture),
                    margin_mm: median_margin(&projection, &aperture),
                    turned_gantry: turned(turns(gantry), Turned::GANTRY),
                    turned_collimator: turned(turns(collimator), Turned::COLLIMATOR),
                    turned_table: turned(turns(couch), Turned::TABLE),
                });
            }
            field
        })
        .collect();
    Conformity {
        plan: plan.label.clone(),
        structure_set: rt.label.clone(),
        doses: dose_fields(plan, doses),
        spacing_mm: reference.spacing.unwrap_or(f64::NAN),
        spacing_from,
        targets: targets.into_iter().map(|(t, _)| t).collect(),
        fields,
    }
}

/// Normal and slice spacing of the CT images among `files` (Part 10) of the frame of
/// reference `frame`: the series with the most images; no spacing with fewer than two.
pub fn ct_reference(files: &[Vec<u8>], frame: Option<&str>) -> GeometryReference {
    let mut series: std::collections::BTreeMap<String, Vec<(Vec3, Vec3, String)>> =
        Default::default();
    for bytes in files {
        let Ok(obj) = dicom_object::from_reader(&bytes[128.min(bytes.len())..]) else {
            continue;
        };
        let text = |tag| {
            obj.element(tag)
                .ok()
                .and_then(|e| e.to_str().ok())
                .map(|v| v.trim_end_matches('\0').trim().to_string())
        };
        let floats = |tag| {
            obj.element(tag)
                .ok()
                .and_then(|e| e.to_multi_float64().ok())
        };
        if text(tags::MODALITY).as_deref() != Some("CT")
            || frame.is_some_and(|f| text(tags::FRAME_OF_REFERENCE_UID).as_deref() != Some(f))
        {
            continue;
        }
        let (Some(position), Some(orientation)) = (
            floats(tags::IMAGE_POSITION_PATIENT).and_then(|v| Vec3::from_slice(&v)),
            floats(tags::IMAGE_ORIENTATION_PATIENT),
        ) else {
            continue;
        };
        if orientation.len() != 6 {
            continue;
        }
        let normal = Vec3::new(orientation[0], orientation[1], orientation[2])
            .cross(Vec3::new(orientation[3], orientation[4], orientation[5]))
            .normalized();
        let sop = text(tags::SOP_INSTANCE_UID).unwrap_or_default();
        let list = series
            .entry(text(tags::SERIES_INSTANCE_UID).unwrap_or_default())
            .or_default();
        if !list.iter().any(|(_, _, s)| *s == sop) {
            list.push((position, normal, sop));
        }
    }
    let Some(images) = series.into_values().max_by_key(Vec::len) else {
        return GeometryReference::default();
    };
    let normal = images[0].1;
    let mut depths: Vec<f64> = images.iter().map(|(p, _, _)| p.dot(normal)).collect();
    depths.sort_by(f64::total_cmp);
    let mut gaps: Vec<f64> = depths
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|g| *g > 1e-3)
        .collect();
    gaps.sort_by(f64::total_cmp);
    GeometryReference {
        frame_of_reference_uid: frame.map(str::to_owned),
        normal: Some(normal),
        spacing: gaps.get(gaps.len() / 2).copied(),
    }
}

/// `rtplan_dump --conformity`: the plan, the structure set, the CT images and the beam doses
/// among `files`; the targets `named` instead of the plan's when given.
pub fn run(
    files: &[Vec<u8>],
    named: Option<&[String]>,
) -> Result<Conformity, Box<dyn std::error::Error>> {
    let mut plan = None;
    let mut rt = None;
    let mut doses = Vec::new();
    for bytes in files {
        let obj = dicom_object::from_reader(&bytes[128..])?;
        let class = obj
            .element(tags::SOP_CLASS_UID)?
            .to_str()?
            .trim_end_matches('\0')
            .to_string();
        if PlanClass::from_uid(&class).is_some() {
            plan = Some(oxideviewer_core::rtplan::decode_rtplan(bytes)?);
        } else if class == "1.2.840.10008.5.1.4.1.1.481.3" {
            rt = Some(decode_rtstruct(bytes)?);
        } else if let Some(dose) = read_beam_dose(bytes) {
            doses.push(dose);
        }
    }
    let plan = plan.ok_or("no RTPLAN among the files")?;
    if rt.is_none() && doses.is_empty() {
        return Err("no RTSTRUCT nor beam dose among the files".into());
    }
    let ct = ct_reference(files, plan.frame_of_reference_uid.as_deref());
    Ok(conformity(&plan, rt.as_ref(), &ct, &doses, named))
}
