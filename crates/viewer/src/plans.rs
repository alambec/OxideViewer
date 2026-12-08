//! RT Plans in the viewer: the plans read so far (workspace store), what the
//! « Plan » tab writes about them, the isocentre markers drawn on the images
//! of their frame of reference, and the beams of a 3D cell and its beam's-eye
//! view (`scene_3d`, `bev_target`: spec « vrt-rtplan » §7 and §8).
//!
//! The chosen beam shows one step (`Plans::point`): a control point, or for
//! an ion beam with energy layers one layer (`step_count`, `step_point`: the
//! layer's first control point places it). An ion beam draws in 3D its axis
//! and the convex envelope of all its spots (computed once per plan,
//! `envelopes`); its beam's-eye view the spots of the shown layer (`IonBev`):
//! circles up to `MAX_SPOT_CIRCLES`, beyond a density grid of
//! `DENSITY_CELL_MM` (`SpotDrawing`).

use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::geometry::Vec3;
use std::borrow::Cow;
use std::collections::BTreeMap;

use oxideviewer_core::colormap::Colormap;
use oxideviewer_core::rtplan::{
    Aperture, ApertureRefusal, ApplicatorField, ApplicatorShape, Beam, BeamFrame, BeamIssue,
    BlockType, CIRCLE_SIDES, ControlPoint, DEFAULT_SAD_MM, DosimeterUnit, ElectronField,
    ElectronRefusal, EnergyLayer, Field, FieldRefusal, FrameRefusal, IonBeam, IonSource,
    LimitingDevice, MlcSummary, Particle, PlanClass, RtPlan, ScanMode, beam_frame, beam_frame_at,
    envelope, field, gantry_samples, source_direction,
};
use oxideviewer_core::study::SeriesSummary;
use oxideviewer_core::vrt::beams::arc_samples;
use oxideviewer_core::vrt::{Modality3d, bev_half_mm, envelope_half_mm};

use crate::i18n::{tr, trf};
use crate::vrt::BevView;

/// Colours of the beams of an isocentre, in beam order (2D and 3D).
const BEAM_COLORS: [&str; 6] = [
    "#ffd24d", "#5acce6", "#ff8a65", "#b388ff", "#69f0ae", "#f48fb1",
];

/// Colour of the beam of rank `rank` among those of its isocentre
/// (`BeamAxis::rank`): the same in 2D and in 3D.
pub fn beam_color(rank: usize) -> &'static str {
    BEAM_COLORS[rank % BEAM_COLORS.len()]
}

/// Whether a series is an RT Plan.
pub fn is_rtplan_series(series: &SeriesSummary) -> bool {
    series.modality.trim() == "RTPLAN"
}

/// A plan read from the PACS.
#[derive(Clone)]
pub struct LoadedPlan {
    pub sop_uid: String,
    pub series_uid: String,
    pub plan: Arc<RtPlan>,
    /// Its isocentres are drawn on the images.
    pub shown: RwSignal<bool>,
    /// Numbers of its beams whose eye is closed: neither their 2D axis nor
    /// their 3D lines are drawn (all visible by default).
    pub hidden_beams: RwSignal<Vec<Option<i32>>>,
    /// The envelope of the spots of each of its beams (`envelopes`), by
    /// index in `plan.beams`.
    pub envelopes: Arc<[Vec<[f64; 2]>]>,
}

/// The convex envelope of the spots of each beam of `plan`, by index in
/// `plan.beams` (`rtplan::envelope`, gantry X and Y in the isocentre plane,
/// mm): empty for a beam that is not a scanned ion beam (`ScanMode::
/// is_modulated`, as `vrt::beams::ion_drawing`). Computed once when the plan
/// is read: a sort of every spot (~7 ms for 10⁵ spots), not to be redone at
/// each step of the 3D or of the beam's-eye view.
pub fn envelopes(plan: &RtPlan) -> Arc<[Vec<[f64; 2]>]> {
    plan.beams.iter().map(beam_envelope).collect()
}

fn beam_envelope(beam: &Beam) -> Vec<[f64; 2]> {
    match beam.ion_beam.as_ref() {
        Some(ion) if beam.ion && ion.scan_mode.is_modulated() => envelope(ion),
        _ => Vec::new(),
    }
}

impl PartialEq for LoadedPlan {
    fn eq(&self, other: &Self) -> bool {
        self.sop_uid == other.sop_uid
    }
}

/// The plans of the workspace (`Copy`).
#[derive(Clone, Copy)]
pub struct Plans {
    list: RwSignal<Vec<LoadedPlan>>,
    /// The beam chosen in the « Plan » tab: (plan SOP, beam number).
    selected: RwSignal<Option<(String, Option<i32>)>>,
    /// Step shown of the chosen beam (0 = the first; the others show their
    /// first): its control point, or its energy layer for an ion beam with
    /// layers (`step_count`).
    point: RwSignal<usize>,
}

impl Default for Plans {
    fn default() -> Self {
        Plans::new()
    }
}

impl Plans {
    pub fn new() -> Plans {
        Plans {
            list: RwSignal::new(Vec::new()),
            selected: RwSignal::new(None),
            point: RwSignal::new(0),
        }
    }

    /// The beam chosen in the « Plan » tab: (plan SOP, beam number).
    pub fn selected(&self) -> RwSignal<Option<(String, Option<i32>)>> {
        self.selected
    }

    /// Chooses beam `number` of plan `sop_uid`; another beam than the chosen
    /// one starts at its first control point.
    pub fn select(&self, sop_uid: &str, number: Option<i32>) {
        let same = self.selected.with_untracked(|s| {
            s.as_ref()
                .is_some_and(|(sop, n)| sop == sop_uid && *n == number)
        });
        if !same {
            self.point.set(0);
        }
        self.selected.set(Some((sop_uid.to_owned(), number)));
    }

    /// Step shown of the chosen beam: its control point, or its energy layer
    /// for an ion beam with layers.
    pub fn point(&self) -> RwSignal<usize> {
        self.point
    }

    /// Shows step `k` of the chosen beam, which has `points` (`step_count`;
    /// bounded to the last one).
    pub fn set_point(&self, k: usize, points: usize) {
        self.point.set(k.min(points.saturating_sub(1)));
    }

    pub fn list(&self) -> RwSignal<Vec<LoadedPlan>> {
        self.list
    }

    pub fn get(&self, sop_uid: &str) -> Option<LoadedPlan> {
        self.list
            .try_with_untracked(|l| l.iter().find(|p| p.sop_uid == sop_uid).cloned())
            .flatten()
    }

    /// Adds `plan`, replacing another instance of the same series.
    pub fn insert(&self, plan: LoadedPlan) {
        self.list.update(|l| {
            l.retain(|p| p.series_uid != plan.series_uid);
            l.push(plan);
        });
    }

    pub fn remove(&self, sop_uid: &str) {
        self.list.update(|l| l.retain(|p| p.sop_uid != sop_uid));
        if self
            .selected
            .with_untracked(|s| s.as_ref().is_some_and(|(sop, _)| sop == sop_uid))
        {
            self.selected.set(None);
            self.point.set(0);
        }
    }

    /// Isocentre markers of the shown plans of frame of reference `frame`.
    /// Series of the shown plans of frame of reference `frame`: those whose
    /// isocentres are drawn on its images. Tracked.
    pub fn shown_series(&self, frame: Option<&str>) -> Vec<String> {
        let Some(frame) = frame else {
            return Vec::new();
        };
        self.list.with(|l| {
            l.iter()
                .filter(|p| p.shown.get())
                .filter(|p| p.plan.frame_of_reference_uid.as_deref() == Some(frame))
                .map(|p| p.series_uid.clone())
                .collect()
        })
    }

    pub fn marks(&self, frame: Option<&str>) -> Vec<PlanMark> {
        let Some(frame) = frame else {
            return Vec::new();
        };
        self.list.with(|l| {
            l.iter()
                .filter(|p| p.shown.get())
                .filter(|p| p.plan.frame_of_reference_uid.as_deref() == Some(frame))
                .flat_map(|p| {
                    let chosen = self.selected.with(|s| {
                        s.as_ref()
                            .filter(|(sop, _)| *sop == p.sop_uid)
                            .map(|(_, number)| *number)
                    });
                    let hidden = p.hidden_beams.get();
                    let mut marks = marks_of(&p.plan);
                    for mark in &mut marks {
                        mark.axes.retain(|axis| !hidden.contains(&axis.number));
                        for axis in &mut mark.axes {
                            axis.selected = chosen.is_some_and(|n| n == axis.number);
                        }
                    }
                    marks
                })
                .collect()
        })
    }

    /// `f` of the plans as `PlanInput`s, in loading order (tracked: the
    /// list, each plan's eye and hidden beams).
    fn with_inputs<R>(&self, f: impl FnOnce(&[PlanInput]) -> R) -> R {
        let held: Vec<(LoadedPlan, bool, Vec<Option<i32>>)> = self.list.with(|l| {
            l.iter()
                .map(|p| (p.clone(), p.shown.get(), p.hidden_beams.get()))
                .collect()
        });
        let inputs: Vec<PlanInput> = held
            .iter()
            .map(|(p, shown, hidden)| PlanInput {
                sop: &p.sop_uid,
                plan: &p.plan,
                shown: *shown,
                hidden,
                envelopes: &p.envelopes,
            })
            .collect();
        f(&inputs)
    }

    /// The beams a 3D cell of a CT of frame of reference `frame` draws
    /// (`scene_3d`, the chosen beam at `point`). Tracked.
    pub fn scene_3d(&self, frame: Option<&str>) -> Vec<Beam3d> {
        let selected = self.selected.get();
        let point = self.point.get();
        self.with_inputs(|inputs| scene_3d(inputs, frame, selected.as_ref(), point))
    }

    /// What the beam's-eye view `bev` of a 3D cell of a `base` (CT or MR) of
    /// frame of reference `frame` looks from (`bev_target`), at `point` when
    /// its beam is the chosen one, else at its first control point. Tracked.
    pub fn bev_target(
        &self,
        frame: Option<&str>,
        base: Modality3d,
        bev: &BevView,
    ) -> Result<BevTarget, String> {
        let chosen = self.selected.with(|s| {
            s.as_ref()
                .is_some_and(|(sop, number)| *sop == bev.plan && *number == bev.beam)
        });
        let point = if chosen { self.point.get() } else { 0 };
        self.with_inputs(|inputs| bev_target(inputs, frame, base, bev, point))
    }

    /// The beam's-eye view the `B` key of a 3D cell of a CT of frame of
    /// reference `frame` enters (`bev_entry`). Tracked.
    pub fn bev_entry(&self, frame: Option<&str>) -> Option<BevView> {
        let selected = self.selected.get();
        self.with_inputs(|inputs| bev_entry(inputs, frame, selected.as_ref()))
    }

    /// The beam ↑ / ↓ turn the beam's-eye view `bev` of a 3D cell of a CT of
    /// frame of reference `frame` to (`bev_step_beam`). Tracked.
    pub fn bev_step_beam(&self, frame: Option<&str>, bev: &BevView, step: i32) -> Option<BevView> {
        self.with_inputs(|inputs| bev_step_beam(inputs, frame, bev, step))
    }
}

/// An isocentre to draw on the images.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanMark {
    pub position: Vec3,
    /// « ISO » and the plan; the beams in the tooltip.
    pub label: String,
    pub beams: String,
    /// Central axes of the treatment beams aimed at it whose patient
    /// position is known.
    pub axes: Vec<BeamAxis>,
}

/// The central axis of a beam: unit vectors from the isocentre toward the
/// source, one for a static beam, along the rotation for an arc.
#[derive(Debug, Clone, PartialEq)]
pub struct BeamAxis {
    pub number: Option<i32>,
    pub name: String,
    pub directions: Vec<Vec3>,
    pub arc: bool,
    /// Chosen in the « Plan » tab: drawn wider.
    pub selected: bool,
    /// Rank among the axes of its isocentre (`marks_of`), whether the others
    /// are hidden or not: its colour (`beam_color`), the same in 3D.
    pub rank: usize,
}

/// Same isocentre (mm).
const SAME_ISOCENTER_MM: f64 = 0.5;

/// The axis of `beam` of `plan`, when its patient position is known and its
/// gantry stays level (`Beam::tilted_gantry`: the summary's axis would miss
/// the pitch; the 3D refuses it too).
pub fn beam_axis(plan: &RtPlan, beam: &Beam) -> Option<BeamAxis> {
    if beam.tilted_gantry().is_some() {
        return None;
    }
    let position = plan.position_of(beam)?;
    let table = beam.table_top();
    let directions: Option<Vec<Vec3>> = gantry_samples(beam)
        .into_iter()
        .map(|g| source_direction(position, g, table))
        .collect();
    let directions = directions.filter(|d| !d.is_empty())?;
    Some(BeamAxis {
        number: beam.number,
        name: beam.display_name(),
        directions,
        arc: beam.is_arc(),
        selected: false,
        rank: 0,
    })
}

/// The axes of the treatment beams of `plan` aimed at the isocentre `iso`
/// whose patient position is known (`beam_axis`), ranked in beam order, with
/// the index of their beam in `plan.beams`.
fn aimed_axes(plan: &RtPlan, iso: Vec3) -> Vec<(usize, BeamAxis)> {
    plan.beams
        .iter()
        .enumerate()
        .filter(|(_, b)| b.is_treatment())
        .filter(|(_, b)| {
            b.isocenter
                .is_some_and(|p| (p - iso).norm() <= SAME_ISOCENTER_MM)
        })
        .filter_map(|(i, b)| beam_axis(plan, b).map(|axis| (i, axis)))
        .enumerate()
        .map(|(rank, (i, axis))| (i, BeamAxis { rank, ..axis }))
        .collect()
}

/// The isocentre markers of a plan.
pub fn marks_of(plan: &RtPlan) -> Vec<PlanMark> {
    let isos = plan.isocenters();
    let several = isos.len() > 1;
    isos.into_iter()
        .enumerate()
        .map(|(i, iso)| PlanMark {
            position: iso.position,
            label: if several {
                format!("ISO {} · {}", i + 1, plan.display_label())
            } else {
                format!("ISO · {}", plan.display_label())
            },
            beams: iso.beams.join(", "),
            axes: aimed_axes(plan, iso.position)
                .into_iter()
                .map(|(_, axis)| axis)
                .collect(),
        })
        .collect()
}

/// A plan as `scene_3d` and `bev_target` read it (already decoded).
#[derive(Debug, Clone, Copy)]
pub struct PlanInput<'a> {
    /// SOP Instance UID of the plan.
    pub sop: &'a str,
    pub plan: &'a RtPlan,
    /// Its eye (`LoadedPlan::shown`).
    pub shown: bool,
    /// Numbers of its hidden beams (`LoadedPlan::hidden_beams`).
    pub hidden: &'a [Option<i32>],
    /// The envelope of the spots of each beam (`LoadedPlan::envelopes`);
    /// computed when needed when it does not have one per beam (tests).
    pub envelopes: &'a [Vec<[f64; 2]>],
}

impl PlanInput<'_> {
    /// The envelope of the spots of beam `index` of the plan (`envelopes`).
    fn envelope(&self, index: usize) -> Cow<'_, [[f64; 2]]> {
        match self.envelopes.get(index) {
            Some(hull) if self.envelopes.len() == self.plan.beams.len() => Cow::Borrowed(hull),
            _ => Cow::Owned(
                self.plan
                    .beams
                    .get(index)
                    .map(beam_envelope)
                    .unwrap_or_default(),
            ),
        }
    }
}

/// A beam drawn in a 3D cell (spec « vrt-rtplan » §6, §7).
#[derive(Debug, Clone, PartialEq)]
pub struct Beam3d {
    /// SOP Instance UID of its plan.
    pub plan: String,
    pub number: Option<i32>,
    pub name: String,
    /// `beam_color` of its rank among the beams of its isocentre, as in 2D.
    pub color: &'static str,
    /// Chosen in the « Plan » tab: drawn wider, at the shown point.
    pub selected: bool,
    /// Control point shown (`Plans::point` for the chosen beam, its layer's
    /// first point for an ion beam, else 0), and how many it has.
    pub point: usize,
    pub points: usize,
    /// The energy layer shown of an ion beam with layers (`step_count`).
    pub layer: Option<usize>,
    pub arc: bool,
    pub treatment: bool,
    /// Its frame at the shown point.
    pub frame: BeamFrame,
    /// The convex envelope of all the spots of a scanned ion beam (gantry X
    /// and Y in the isocentre plane, mm; `envelopes`), drawn at each of its
    /// fields' frames; empty for any other beam.
    pub envelope: Vec<[f64; 2]>,
    /// Fields drawn, by control point: the shown one for a static beam; the
    /// first, the shown and the last ones for an arc (once each, in order);
    /// an aperture, or the field of an electron beam (`rtplan::field`).
    pub fields: Vec<(usize, BeamFrame, Result<Field, FieldRefusal>)>,
    /// Frames of the fan of an arc (`arc_samples`); empty for a static beam.
    pub fan: Vec<BeamFrame>,
}

/// What a beam's-eye view looks from: a beam of a shown plan at a control
/// point (spec « vrt-rtplan » §8).
#[derive(Debug, Clone, PartialEq)]
pub struct BevTarget {
    /// SOP Instance UID of the plan.
    pub plan: String,
    pub number: Option<i32>,
    pub name: String,
    /// `RtPlan::display_label`.
    pub plan_label: String,
    /// `beam_color` of its rank among the beams of its isocentre, as in 2D
    /// (the first colour for a beam without a 2D axis: a setup beam).
    pub color: &'static str,
    pub frame: BeamFrame,
    /// Its field at the point, when it has one: an aperture, or an electron
    /// field (applicator, insert).
    pub field: Option<Field>,
    /// Half width of the view in the isocentre plane (`bev_half_mm`; of the
    /// envelope of its spots for an ion beam, `envelope_half_mm`).
    pub half_mm: f64,
    /// Control point shown (the first of the shown layer for an ion beam),
    /// and how many the beam has.
    pub point: usize,
    pub points: usize,
    /// The energy layer shown of an ion beam with layers and its spots.
    pub ion: Option<IonBev>,
}

impl BevTarget {
    /// The step shown and how many there are: the energy layer of an ion
    /// beam with layers, else the control point.
    pub fn steps(&self) -> (usize, usize) {
        match &self.ion {
            Some(ion) => (ion.layer, ion.layers),
            None => (self.point, self.points),
        }
    }

    /// The step ← / → go to from the one shown (`BevKey::Point(step)`): `step`
    /// control points — energy layers for an ion beam with layers — later
    /// (earlier when negative), within the beam's; `None` when that is the one
    /// shown (the first or the last reached, or no step).
    pub fn stepped(&self, step: i32) -> Option<usize> {
        let (shown, count) = self.steps();
        let last = count.saturating_sub(1);
        let next = shown.saturating_add_signed(step as isize).min(last);
        (next != shown).then_some(next)
    }
}

/// Most spots of a layer a beam's-eye view draws as circles: beyond, its
/// density on a grid (BF-16 probes: Chromium passes 16 ms of drawing between
/// 4 000 and 5 000 SVG circles; a margin of 2 for slower machines and the
/// other layers).
pub const MAX_SPOT_CIRCLES: usize = 2000;
/// Side of a cell of the density grid of a dense layer (mm in the isocentre
/// plane), times the smallest power of two whose grid over the box of the
/// layer's spots holds at most `MAX_DENSITY_CELLS` cells.
pub const DENSITY_CELL_MM: f64 = 2.0;
pub const MAX_DENSITY_CELLS: usize = 16384;
/// Spots farther than this from the axis along the gantry's X or Y (mm in the
/// isocentre plane) are not put in the density grid, nor those whose position
/// or weight is not a number: far beyond any scanned field, they would only
/// widen its cells (said, `DensityGrid::left_out`).
pub const MAX_SPOT_MM: f64 = 1000.0;
/// Levels of the density grid (one SVG path each).
pub const DENSITY_LEVELS: usize = 8;

/// The energy layer an ion beam's beam's-eye view shows (`BevTarget::ion`).
#[derive(Debug, Clone, PartialEq)]
pub struct IonBev {
    /// Its index among the beam's layers, and how many there are.
    pub layer: usize,
    pub layers: usize,
    /// Nominal Beam Energy (MeV per nucleon).
    pub energy_mev: Option<f64>,
    /// MeV for protons, MeV/u for other ions (`energy_unit`).
    pub energy_unit: &'static str,
    /// Spots its first control point gives (drawn or not).
    pub spot_count: usize,
    /// The colour of its energy among the beam's (`energy_color`).
    pub color: [u8; 3],
    pub spots: SpotDrawing,
}

/// How the spots of a layer are drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum SpotDrawing {
    /// Each spot a circle (at most `MAX_SPOT_CIRCLES`; none for a layer
    /// without spots).
    Circles(Vec<SpotMark>),
    /// Their weights summed on a grid (`density_grid`).
    Density(DensityGrid),
}

/// A spot of a layer: gantry X and Y (mm, isocentre plane), its meterset
/// weight as written, and the radius of its circle in parts of the largest
/// (√ of its weight over the largest weight of the beam's spots: the area
/// follows the weight).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpotMark {
    pub x: f64,
    pub y: f64,
    pub weight: f64,
    pub radius: f64,
}

/// The density of the spots of a layer: cell `[i, j]` covers `[i c, (i + 1)
/// c) × [j c, (j + 1) c)` of gantry X and Y (mm, `c` = `cell_mm`); the cells
/// holding at least one spot by level of the sum of their weights (level `k`
/// in `levels[k − 1]`: up to `k / DENSITY_LEVELS` of the largest sum).
#[derive(Debug, Clone, PartialEq)]
pub struct DensityGrid {
    pub cell_mm: f64,
    pub levels: Vec<Vec<[i64; 2]>>,
    /// Cells drawn, all levels together.
    pub cells: usize,
    /// Spots left out: a position or a weight that is not a number, or farther
    /// than `MAX_SPOT_MM` from the axis.
    pub left_out: usize,
}

/// What a 3D cell draws of the plans of its CT's frame of reference.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlanScene3d {
    pub beams: Vec<Beam3d>,
    /// Isocentres and their labels (« ISO · plan »).
    pub isocenters: Vec<(Vec3, String)>,
    /// What the cell's beam's-eye view looks from, when it has one.
    pub bev: Option<BevTarget>,
}

/// Control points of a beam: 1 for a beam without any (its summary).
pub fn point_count(beam: &Beam) -> usize {
    beam.points.len().max(1)
}

/// Whether `plan` lies in frame of reference `frame` (a known one).
fn in_frame(plan: &RtPlan, frame: Option<&str>) -> bool {
    frame.is_some() && plan.frame_of_reference_uid.as_deref() == frame
}

/// Rank of each beam of `plan` among the beams of its isocentre's marker
/// (`marks_of`), by index in `plan.beams`; `None` for a beam without an axis
/// in 2D.
fn beam_ranks(plan: &RtPlan) -> Vec<Option<usize>> {
    let mut ranks = vec![None; plan.beams.len()];
    for iso in plan.isocenters() {
        for (i, axis) in aimed_axes(plan, iso.position) {
            ranks[i].get_or_insert(axis.rank);
        }
    }
    ranks
}

/// The beams a 3D cell of a CT of frame of reference `frame` draws (spec
/// « vrt-rtplan » §6, §7): of the shown plans of that frame (none without a
/// frame), each visible treatment beam whose frame `beam_frame` places at its
/// shown point — step `point` for the `selected` one (a control point, or an
/// energy layer of an ion beam, `step_point`; bounded to its last), the first
/// for the others (a tilted table top and ion beams included, the envelope of
/// a scanned ion beam's spots with them). Never an unknown patient position
/// or a tilted gantry (their 2D axis stays); setup beams are not drawn (as in
/// 2D). In plan then file order.
pub fn scene_3d(
    plans: &[PlanInput],
    frame: Option<&str>,
    selected: Option<&(String, Option<i32>)>,
    point: usize,
) -> Vec<Beam3d> {
    plans
        .iter()
        .filter(|p| p.shown && in_frame(p.plan, frame))
        .flat_map(|p| {
            let ranks = beam_ranks(p.plan);
            p.plan
                .beams
                .iter()
                .zip(ranks)
                .enumerate()
                .filter(|(_, (beam, _))| beam.is_treatment() && !p.hidden.contains(&beam.number))
                .filter_map(move |(index, (beam, rank))| {
                    let chosen = selected
                        .is_some_and(|(sop, number)| sop == p.sop && *number == beam.number);
                    let points = point_count(beam);
                    let step = if chosen { point } else { 0 };
                    let shown = step_point(beam, step);
                    let layer = ion_layers(beam).map(|l| step.min(l.len() - 1));
                    let at_shown = beam_frame(p.plan, beam, shown).ok()?;
                    let arc = beam.is_arc();
                    let field_points = if arc {
                        let mut first_shown_last = vec![0, shown, points - 1];
                        first_shown_last.dedup();
                        first_shown_last
                    } else {
                        vec![shown]
                    };
                    let fields = field_points
                        .into_iter()
                        .filter_map(|k| {
                            let at = if k == shown {
                                at_shown.clone()
                            } else {
                                beam_frame(p.plan, beam, k).ok()?
                            };
                            Some((k, at, field(beam, k)))
                        })
                        .collect();
                    let fan = if arc {
                        arc_samples(beam)
                            .into_iter()
                            .filter_map(|(k, gantry)| beam_frame_at(p.plan, beam, k, gantry).ok())
                            .collect()
                    } else {
                        Vec::new()
                    };
                    Some(Beam3d {
                        plan: p.sop.to_owned(),
                        number: beam.number,
                        name: beam.display_name(),
                        color: beam_color(rank.unwrap_or(0)),
                        selected: chosen,
                        point: shown,
                        points,
                        layer,
                        arc,
                        treatment: beam.is_treatment(),
                        frame: at_shown,
                        envelope: p.envelope(index).into_owned(),
                        fields,
                        fan,
                    })
                })
        })
        .collect()
}

/// Why a beam's-eye view cannot be (or stay) where it is asked: out of the
/// cell's frame of reference (said in the words of its base, `bev_target`),
/// else the translated text.
enum BevRefused {
    OutOfFrame,
    Said(String),
}

/// What the beam's-eye view `bev` of a 3D cell of a `base` (CT or MR) of
/// frame of reference `frame` looks from at control point `point` (bounded
/// to the beam's last): its beam of a shown plan of that frame, visible,
/// whose frame `beam_frame` places — a setup beam too (reference images).
/// The error says why the view cannot be (or stay) there, translated, the
/// frame of reference named after the cell's base (« de la CT », « de
/// l'IRM »).
pub fn bev_target(
    plans: &[PlanInput],
    frame: Option<&str>,
    base: Modality3d,
    bev: &BevView,
    point: usize,
) -> Result<BevTarget, String> {
    look_from(plans, frame, bev, point).map_err(|why| match why {
        BevRefused::Said(text) => text,
        BevRefused::OutOfFrame => match base {
            Modality3d::Ct => tr("Vue du faisceau : le plan n'est pas dans le repère de la CT."),
            Modality3d::Mr => tr("Vue du faisceau : le plan n'est pas dans le repère de l'IRM."),
        }
        .to_owned(),
    })
}

/// What `look_from` looks from, checked: the plan, the index of the beam in it,
/// the control point of the step asked and the beam's frame there.
struct Viewable<'p, 'a> {
    p: &'p PlanInput<'a>,
    index: usize,
    point: usize,
    at: BeamFrame,
}

/// Whether the beam's-eye view `bev` can look from step `point` (`look_from`
/// succeeds), and from where: the plan, the beam and its frame only — never
/// its field, its spots (density grid, largest weight) nor its envelope, so
/// that `bev_entry` and `bev_step_beam` test each candidate beam cheaply.
fn viewable<'p, 'a>(
    plans: &'p [PlanInput<'a>],
    frame: Option<&str>,
    bev: &BevView,
    point: usize,
) -> Result<Viewable<'p, 'a>, BevRefused> {
    let refused = |text: &'static str| Err(BevRefused::Said(tr(text).to_owned()));
    let Some(p) = plans.iter().find(|p| p.sop == bev.plan) else {
        return refused("Vue du faisceau : le plan n'est plus chargé.");
    };
    if !p.shown {
        return refused("Vue du faisceau : le plan est masqué.");
    }
    if !in_frame(p.plan, frame) {
        return Err(BevRefused::OutOfFrame);
    }
    let Some(index) = p.plan.beams.iter().position(|b| b.number == bev.beam) else {
        return refused("Vue du faisceau : faisceau introuvable dans le plan.");
    };
    let beam = &p.plan.beams[index];
    if p.hidden.contains(&beam.number) {
        return refused("Vue du faisceau : le faisceau est masqué.");
    }
    let point = step_point(beam, point);
    let at = bev_frame(p.plan, beam, point).map_err(BevRefused::Said)?;
    Ok(Viewable {
        p,
        index,
        point,
        at,
    })
}

/// `bev_target`, its refusal not yet worded: `viewable`, then what the view
/// shows of the beam (its field, or the shown layer of an ion beam).
fn look_from(
    plans: &[PlanInput],
    frame: Option<&str>,
    bev: &BevView,
    point: usize,
) -> Result<BevTarget, BevRefused> {
    let step = point;
    let Viewable {
        p,
        index,
        point,
        at,
    } = viewable(plans, frame, bev, step)?;
    let beam = &p.plan.beams[index];
    let points = point_count(beam);
    let field = field(beam, point).ok();
    let ion = beam
        .ion_beam
        .as_ref()
        .filter(|_| ion_layers(beam).is_some())
        .map(|ion| ion_bev(ion, step));
    let half_mm = match &ion {
        Some(_) => envelope_half_mm(&p.envelope(index)),
        None => bev_half_mm(&at, field.as_ref().map(Field::aperture)),
    };
    let rank = beam_ranks(p.plan)[index];
    Ok(BevTarget {
        plan: p.sop.to_owned(),
        number: beam.number,
        name: beam.display_name(),
        plan_label: p.plan.display_label(),
        color: beam_color(rank.unwrap_or(0)),
        frame: at,
        field,
        half_mm,
        point,
        points,
        ion,
    })
}

/// The energy layers of an ion beam that has some; `None` for any other beam
/// (its steps are its control points).
pub fn ion_layers(beam: &Beam) -> Option<&[EnergyLayer]> {
    beam.ion_beam
        .as_ref()
        .filter(|_| beam.ion)
        .map(|ion| ion.layers.as_slice())
        .filter(|layers| !layers.is_empty())
}

/// Steps of a beam (`Plans::point`): the energy layers of an ion beam with
/// layers, else its control points (`point_count`).
pub fn step_count(beam: &Beam) -> usize {
    ion_layers(beam).map_or_else(|| point_count(beam), <[EnergyLayer]>::len)
}

/// The control point of step `step` of `beam` (bounded to its last step):
/// the first control point of that energy layer for an ion beam with layers
/// (bounded to the beam's points), else the control point `step`.
pub fn step_point(beam: &Beam, step: usize) -> usize {
    let last = point_count(beam) - 1;
    match ion_layers(beam) {
        Some(layers) => layers[step.min(layers.len() - 1)].control_points[0].min(last),
        None => step.min(last),
    }
}

/// Energy unit of an ion beam's layers: MeV for protons, MeV per nucleon
/// (MeV/u) for heavier ions (PS3.3: Nominal Beam Energy of an ion beam is per
/// nucleon).
pub fn energy_unit(ion: &IonBeam) -> &'static str {
    match ion.particle {
        Particle::Proton => "MeV",
        _ => "MeV/u",
    }
}

/// Colour of energy `energy` among the layers of `ion` (`Colormap::Rainbow`:
/// blue for the lowest, red for the highest; the middle green for a beam of
/// one energy, or a layer without one).
pub fn energy_color(ion: &IonBeam, energy: Option<f64>) -> [u8; 3] {
    let t = match (energy, ion.energy_range()) {
        (Some(e), Some((lo, hi))) if hi > lo => (e - lo) / (hi - lo),
        _ => 0.5,
    };
    Colormap::Rainbow.rgb(t)
}

/// Layer `step` (bounded to the last) of an ion beam with layers as its
/// beam's-eye view shows it: circles up to `MAX_SPOT_CIRCLES` spots, a density
/// grid beyond (`density_grid`).
fn ion_bev(ion: &IonBeam, step: usize) -> IonBev {
    let layers = ion.layers.len();
    let index = step.min(layers - 1);
    let layer = &ion.layers[index];
    let spots = if layer.spots.len() > MAX_SPOT_CIRCLES {
        SpotDrawing::Density(density_grid(&layer.spots))
    } else {
        let largest = ion
            .spots()
            .map(|s| s.weight)
            .filter(|w| w.is_finite())
            .fold(0.0f64, f64::max);
        SpotDrawing::Circles(
            layer
                .spots
                .iter()
                .map(|s| SpotMark {
                    x: s.x,
                    y: s.y,
                    weight: s.weight,
                    radius: if largest > 0.0 && s.weight > 0.0 {
                        (s.weight / largest).sqrt().min(1.0)
                    } else {
                        0.0
                    },
                })
                .collect(),
        )
    };
    IonBev {
        layer: index,
        layers,
        energy_mev: layer.energy_mev,
        energy_unit: energy_unit(ion),
        spot_count: layer.spot_count,
        color: energy_color(ion, layer.energy_mev),
        spots,
    }
}

/// The density of `spots` on a grid of `DENSITY_CELL_MM` × the smallest power
/// of two whose cells over the box of the spots number at most
/// `MAX_DENSITY_CELLS` (computed from that box, one pass over the spots): the
/// sum of the weights of the spots of each cell (a negative weight counted as
/// 0), by level of that sum over the largest (`DENSITY_LEVELS`; level 1 at
/// least, a cell of zero weights too). A spot whose position or weight is not
/// a number, or farther than `MAX_SPOT_MM` from the axis, is left out and
/// counted (`left_out`).
pub fn density_grid(spots: &[oxideviewer_core::rtplan::Spot]) -> DensityGrid {
    let usable = |s: &&oxideviewer_core::rtplan::Spot| {
        s.weight.is_finite() && s.x.abs() <= MAX_SPOT_MM && s.y.abs() <= MAX_SPOT_MM
    };
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    let mut kept = 0;
    for s in spots.iter().filter(usable) {
        kept += 1;
        for (i, v) in [s.x, s.y].into_iter().enumerate() {
            lo[i] = lo[i].min(v);
            hi[i] = hi[i].max(v);
        }
    }
    // Cells of side `c` the box covers: at most (2 MAX_SPOT_MM / c + 1)² ≤
    // MAX_DENSITY_CELLS from c = 16 mm on, so a few steps at most.
    let covered = |c: f64| -> f64 {
        (0..2)
            .map(|i| (hi[i] / c).floor() - (lo[i] / c).floor() + 1.0)
            .product()
    };
    let mut cell_mm = DENSITY_CELL_MM;
    while kept > 0 && covered(cell_mm) > MAX_DENSITY_CELLS as f64 {
        cell_mm *= 2.0;
    }
    let mut sums: BTreeMap<[i64; 2], f64> = BTreeMap::new();
    for s in spots.iter().filter(usable) {
        let key = [
            (s.x / cell_mm).floor() as i64,
            (s.y / cell_mm).floor() as i64,
        ];
        *sums.entry(key).or_insert(0.0) += s.weight.max(0.0);
    }
    let largest = sums.values().copied().fold(0.0f64, f64::max);
    let mut levels = vec![Vec::new(); DENSITY_LEVELS];
    for (cell, sum) in &sums {
        let level = if largest > 0.0 {
            ((sum / largest) * DENSITY_LEVELS as f64).ceil() as usize
        } else {
            1
        };
        levels[level.clamp(1, DENSITY_LEVELS) - 1].push(*cell);
    }
    DensityGrid {
        cell_mm,
        levels,
        cells: sums.len(),
        left_out: spots.len() - kept,
    }
}

/// The beam's-eye view the `B` key of a 3D cell of a CT of frame of reference
/// `frame` enters (spec « vrt-rtplan » §12): the `selected` beam when it can
/// be looked from there (`bev_target` at its first point succeeds: a setup
/// beam too), else the first beam the cell draws (`scene_3d`: the first
/// visible treatment beam of the first shown plan of that frame); `None`
/// when there is none.
pub fn bev_entry(
    plans: &[PlanInput],
    frame: Option<&str>,
    selected: Option<&(String, Option<i32>)>,
) -> Option<BevView> {
    if let Some((plan, beam)) = selected {
        let chosen = BevView {
            plan: plan.clone(),
            beam: *beam,
        };
        if viewable(plans, frame, &chosen, 0).is_ok() {
            return Some(chosen);
        }
    }
    scene_3d(plans, frame, None, 0)
        .into_iter()
        .next()
        .map(|b| BevView {
            plan: b.plan,
            beam: b.number,
        })
}

/// The beam ↑ / ↓ turn the beam's-eye view `bev` of a 3D cell of a CT of frame of reference
/// `frame` to (spec « vrt-rtplan » §8, `BevKey::Beam(step)`): the `|step|`-th visible
/// treatment beam of its plan after (`step` > 0) or before (`step` < 0) its beam in file order
/// that can be looked from there (`bev_target` at its first point succeeds; hidden, setup and
/// refused beams skipped); `None` past the first or the last of them, without a step, or when
/// its plan or its beam is gone: the view stays.
pub fn bev_step_beam(
    plans: &[PlanInput],
    frame: Option<&str>,
    bev: &BevView,
    step: i32,
) -> Option<BevView> {
    let p = plans.iter().find(|p| p.sop == bev.plan)?;
    let at = p.plan.beams.iter().position(|b| b.number == bev.beam)?;
    let viewable = |b: &&Beam| {
        let view = BevView {
            plan: bev.plan.clone(),
            beam: b.number,
        };
        b.is_treatment() && viewable(plans, frame, &view, 0).is_ok()
    };
    let skip = (step.unsigned_abs() as usize).checked_sub(1)?;
    let next = if step > 0 {
        p.plan.beams[at + 1..].iter().filter(viewable).nth(skip)
    } else {
        p.plan.beams[..at].iter().rev().filter(viewable).nth(skip)
    }?;
    Some(BevView {
        plan: bev.plan.clone(),
        beam: next.number,
    })
}

/// The banner of a beam's-eye view: « Vue du faisceau · AP · Plan fantôme —
/// bras 0°, coll. 0°, table 0° · PC 1 / 2 · DSA 1000 mm » (angles of the
/// point, « (supposée) » after an assumed source-axis distance); for an ion
/// beam with layers « … · couche 1 / 3 · 150 MeV · 49 spots · DSA moyenne
/// 1900 mm » (« DSA virtuelle 2000 mm » when X and Y are equal; « 8000
/// spots, densité sur une grille de 2 mm » for a dense layer, and «, 3 hors de
/// la grille (illisibles ou à plus de 1000 mm de l'axe) » for spots it leaves
/// out).
pub fn bev_banner(target: &BevTarget) -> String {
    let frame = &target.frame;
    let sad = short(frame.sad, 1);
    let sad = match frame.ion_source {
        Some(IonSource::Virtual) => trf("DSA virtuelle {d} mm", &[("d", sad)]),
        Some(IonSource::Mean(_)) => trf("DSA moyenne {d} mm", &[("d", sad)]),
        _ if frame.sad_assumed => trf("DSA {d} mm (supposée)", &[("d", sad)]),
        _ => trf("DSA {d} mm", &[("d", sad)]),
    };
    let step = match &target.ion {
        Some(ion) => {
            let mut parts = vec![trf(
                "couche {k} / {n}",
                &[
                    ("k", (ion.layer + 1).to_string()),
                    ("n", ion.layers.to_string()),
                ],
            )];
            if let Some(e) = ion.energy_mev {
                parts.push(format!("{} {}", short(e, 2), ion.energy_unit));
            }
            parts.push(match &ion.spots {
                SpotDrawing::Density(grid) => {
                    let mut text = trf(
                        "{n} spots, densité sur une grille de {c} mm",
                        &[
                            ("n", ion.spot_count.to_string()),
                            ("c", short(grid.cell_mm, 1)),
                        ],
                    );
                    if grid.left_out > 0 {
                        text.push_str(&trf(
                            ", {n} hors de la grille (illisibles ou à plus de {d} mm de l'axe)",
                            &[
                                ("n", grid.left_out.to_string()),
                                ("d", short(MAX_SPOT_MM, 0)),
                            ],
                        ));
                    }
                    text
                }
                SpotDrawing::Circles(_) => spots_text(ion.spot_count),
            });
            parts.join(" · ")
        }
        None => trf(
            "PC {k} / {n}",
            &[
                ("k", (target.point + 1).to_string()),
                ("n", target.points.to_string()),
            ],
        ),
    };
    let tilt = tilt_text(Some(frame.pitch), Some(frame.roll))
        .map(|t| format!(", {t}"))
        .unwrap_or_default();
    format!(
        "{} — {}, {}, {}{} · {} · {}",
        trf(
            "Vue du faisceau · {beam} · {plan}",
            &[
                ("beam", target.name.clone()),
                ("plan", target.plan_label.clone())
            ],
        ),
        trf("bras {a}", &[("a", angle(frame.gantry))]),
        trf("coll. {a}", &[("a", angle(frame.collimator))]),
        trf("table {a}", &[("a", angle(frame.couch))]),
        tilt,
        step,
        sad
    )
}

/// The keys of a beam's-eye view, under its banner: ← / → the control
/// points, or the energy layers of an ion beam with layers.
pub fn bev_help(target: &BevTarget) -> &'static str {
    match target.ion {
        Some(_) => tr("← → couches · ↑ ↓ faisceaux · Échap pour quitter"),
        None => tr("← → points de contrôle · ↑ ↓ faisceaux · Échap pour quitter"),
    }
}

/// « 1 spot », « 49 spots ».
fn spots_text(n: usize) -> String {
    match n {
        1 => tr("1 spot").to_owned(),
        n => trf("{n} spots", &[("n", n.to_string())]),
    }
}

/// Why `beam` of `plan` cannot be looked from (its « Vue du faisceau »
/// button disabled): its frame refused at its first control point (unknown
/// patient position, tilted gantry…), or an ion beam without virtual
/// source-axis distances, in words; `None` when it can.
pub fn bev_refusal(plan: &RtPlan, beam: &Beam) -> Option<String> {
    bev_frame(plan, beam, 0).err()
}

/// The frame a beam's-eye view of `beam` looks from at control point
/// `point`, else why it cannot, in words: its frame refused, or an ion beam
/// without virtual source-axis distances (`BeamFrame::has_beam_eye`).
fn bev_frame(plan: &RtPlan, beam: &Beam, point: usize) -> Result<BeamFrame, String> {
    let why = match beam_frame(plan, beam, point) {
        Ok(at) if at.has_beam_eye() => return Ok(at),
        Ok(_) => tr("DSA virtuelles absentes").to_owned(),
        Err(r) => refusal_text(&r, point),
    };
    Err(trf("Vue du faisceau impossible : {why}.", &[("why", why)]))
}

/// Name of an angle of `ControlPoint::frame_angles`.
fn angle_name(name: &str) -> &'static str {
    match name {
        "table_pitch" => tr("Tangage du plateau"),
        "table_roll" => tr("Roulis du plateau"),
        "gantry_pitch" => tr("Tangage du bras"),
        "collimator" => tr("Angle du collimateur"),
        "couch" => tr("Angle de la table"),
        "eccentric" => tr("Angle excentrique du plateau"),
        _ => tr("Angle"),
    }
}

/// Why a beam has no frame at control point `point` (0 = the first), in
/// words.
fn refusal_text(refusal: &FrameRefusal, point: usize) -> String {
    match refusal {
        FrameRefusal::UnknownPosition(p) if p.is_empty() => {
            tr("Position du patient absente").to_owned()
        }
        FrameRefusal::UnknownPosition(p) => {
            trf("Position du patient inconnue ({p})", &[("p", p.clone())])
        }
        FrameRefusal::NoGantry => tr("Angle du bras absent").to_owned(),
        FrameRefusal::NoIsocenter => tr("Isocentre absent").to_owned(),
        FrameRefusal::UnknownAngle(name) => trf(
            "{angle} illisible ou absent au point de contrôle {k}",
            &[
                ("angle", angle_name(name).to_owned()),
                ("k", (point + 1).to_string()),
            ],
        ),
        FrameRefusal::GantryPitch(p) => trf("Bras incliné (tangage {p})", &[("p", angle(*p))]),
    }
}

/// What the « Plan » tab says of `beam` in 3D at control point `point`: why
/// it is not drawn (unknown patient position, an angle unreadable at the
/// point, tilted gantry…; a tilted gantry at any point also leaves out its 2D
/// axis, said), what is assumed (source-axis distance, angles no
/// control point gives; an ion beam's virtual source-axis distances absent
/// or averaged), why its field is not drawn (never for an ion beam, whose
/// spots are not yet drawn)
/// (`beam_field_text` of the refusal: an electron beam without applicator, a
/// beam without radiation type…), how an electron field is drawn (the
/// applicator's opening at the isocentre, an approximate divergence, a circle
/// as a polygon), photon blocks not drawn. Empty for a beam drawn as written.
pub fn beam_notes(plan: &RtPlan, beam: &Beam, point: usize) -> Vec<String> {
    let point = point.min(point_count(beam) - 1);
    let not_drawn = |why: String| trf("{why} : non dessiné en 3D", &[("why", why)]);
    let mut notes = Vec::new();
    // A tilted gantry: no axis in 2D (`beam_axis`), said with the 3D's words.
    let tilt = beam.tilted_gantry();
    let frame = beam_frame(plan, beam, point);
    match (tilt, &frame) {
        (Some(_), Err(refusal @ FrameRefusal::GantryPitch(_))) => notes.push(trf(
            "{why} : non dessiné en 2D ni en 3D",
            &[("why", refusal_text(refusal, point))],
        )),
        (Some(p), _) => notes.push(trf(
            "{why} : non dessiné en 2D",
            &[("why", refusal_text(&FrameRefusal::GantryPitch(p), point))],
        )),
        (None, _) => {}
    }
    match frame {
        Err(FrameRefusal::GantryPitch(_)) if tilt.is_some() => {}
        Err(refusal) => notes.push(not_drawn(refusal_text(&refusal, point))),
        Ok(at) => {
            if at.ion_source == Some(IonSource::Absent) {
                notes.push(tr("DSA virtuelles absentes : pas de vue du faisceau").to_owned());
            } else if let Some(IonSource::Mean([x, y])) = at.ion_source {
                notes.push(trf(
                    "DSA virtuelles {x} / {y} mm : source à leur moyenne",
                    &[("x", short(x, 1)), ("y", short(y, 1))],
                ));
            } else if at.sad_assumed {
                notes.push(trf(
                    "DSA absente : {d} mm supposés",
                    &[("d", short(DEFAULT_SAD_MM, 1))],
                ));
            }
            for name in &at.assumed_zero {
                notes.push(trf(
                    "{angle} absent : 0° supposé",
                    &[("angle", angle_name(name).to_owned())],
                ));
            }
        }
    }
    if beam.ion {
        notes.extend(ion_notes(beam));
        return notes;
    }
    match field(beam, point) {
        Ok(Field::Aperture(_)) => {}
        Ok(Field::Electron(e)) => notes.extend(electron_notes(&e)),
        Ok(Field::Applicator(f)) => notes.extend(applicator_notes(f.circle)),
        Err(refusal) => notes.push(beam_field_text(&Err(refusal))),
    }
    let electron = beam.radiation.trim().eq_ignore_ascii_case("ELECTRON") && !beam.ion;
    if !electron && !beam.accessories.blocks.is_empty() {
        notes.push(tr("Blocs lus, non dessinés").to_owned());
    }
    notes
}

/// What is not drawn of an ion beam's spots, or read otherwise than PS3.3
/// pairs them: layers read point by point (`BeamIssue::LayersOutOfPairs`),
/// unreadable spots of a point (`Spots`), spots beyond the reading budget
/// (`TooManySpots`), a passive beam (scan mode other than modulated: no
/// spots).
fn ion_notes(beam: &Beam) -> Vec<String> {
    let mut notes = Vec::new();
    for issue in &beam.issues {
        match issue {
            BeamIssue::LayersOutOfPairs => notes.push(
                tr("Couches hors des paires de points de contrôle : lues point par point")
                    .to_owned(),
            ),
            BeamIssue::Spots { point } => notes.push(trf(
                "Spots illisibles au point de contrôle {k} : couche sans spots",
                &[("k", (point + 1).to_string())],
            )),
            BeamIssue::TooManySpots => notes.push(
                tr("Spots au-delà du budget de lecture : couches lues sans leurs spots").to_owned(),
            ),
            _ => {}
        }
    }
    if let Some(ion) = &beam.ion_beam
        && !ion.scan_mode.is_modulated()
    {
        notes.push(trf(
            "Balayage {mode} : pas de spots à dessiner",
            &[("mode", scan_mode_text(&ion.scan_mode))],
        ));
    }
    notes
}

/// What is approximate in the drawing of an electron field: the plane of the
/// applicator's opening (not fixed by DICOM), the divergence from a virtual
/// source at the source-axis distance, a circle drawn as a polygon.
fn electron_notes(field: &ElectronField) -> Vec<String> {
    let mut notes = applicator_notes(field.circle);
    notes.insert(1, tr("Divergence d'électrons approchée").to_owned());
    notes
}

/// What is approximate in the drawing of a field an applicator shapes (an
/// electron beam's, a photon beam's cone): the plane of its opening (not
/// fixed by DICOM), a `circle` drawn as a polygon.
fn applicator_notes(circle: bool) -> Vec<String> {
    let mut notes = vec![tr("Ouverture de l'applicateur dessinée à l'isocentre").to_owned()];
    if circle {
        notes.push(trf(
            "Applicateur circulaire dessiné en polygone de {n} côtés (aire à 0,2 % près)",
            &[("n", CIRCLE_SIDES.to_string())],
        ));
    }
    notes
}

/// `value` with at most `decimals` decimals, without trailing zeros: `-40`,
/// `32.5`, `0.333`.
fn short(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// Control point `point` of `beam` (bounded to its last) in words: « PC 19 /
/// 37 · bras 0° · coll. 0° · table 0° · poids 0.5 (100 UM) » (inherited
/// values; the weight as a fraction of the final cumulative one, and in the
/// beam's dosimeter unit with its meterset).
pub fn point_text(plan: &RtPlan, beam: &Beam, point: usize) -> String {
    let n = point_count(beam);
    let k = point.min(n - 1);
    let summary;
    let cp = match beam.points.get(k) {
        Some(cp) => cp,
        None => {
            summary = ControlPoint {
                gantry: beam.gantry_start,
                collimator: beam.collimator,
                couch: beam.couch,
                ..ControlPoint::default()
            };
            &summary
        }
    };
    let degrees = |v: Option<f64>| {
        v.filter(|v| v.is_finite())
            .map_or_else(|| "–".to_owned(), angle)
    };
    let mut parts = vec![
        trf(
            "PC {k} / {n}",
            &[("k", (k + 1).to_string()), ("n", n.to_string())],
        ),
        trf("bras {a}", &[("a", degrees(cp.gantry))]),
        trf("coll. {a}", &[("a", degrees(cp.collimator))]),
        trf("table {a}", &[("a", degrees(cp.couch))]),
    ];
    if let Some(e) = cp.eccentric.filter(|e| e.is_finite() && *e != 0.0) {
        parts.push(trf("excentrique {a}", &[("a", angle(e))]));
    }
    parts.extend(tilt_text(cp.table_pitch, cp.table_roll));
    if let Some(w) = cp.weight.filter(|w| w.is_finite()) {
        let total = beam
            .final_meterset_weight
            .filter(|t| t.is_finite() && *t > 0.0);
        let fraction = total.map_or(w, |t| w / t);
        let meterset = total
            .and(plan.beam_meterset(beam.number).and_then(|b| b.meterset))
            .filter(|m| m.is_finite())
            .map(|m| m * fraction);
        parts.push(match (meterset, dosimeter_unit(beam)) {
            (Some(mu), DosimeterUnit::Mu) => trf(
                "poids {w} ({mu} UM)",
                &[("w", short(fraction, 3)), ("mu", short(mu, 1))],
            ),
            (Some(m), unit) => trf(
                "poids {w} ({m})",
                &[("w", short(fraction, 3)), ("m", meterset_text(m, unit))],
            ),
            (None, _) => trf("poids {w}", &[("w", short(fraction, 3))]),
        });
    }
    parts.join(" · ")
}

/// The table top tilt in words, « plateau : tangage 3°, roulis -2° » (« – »
/// for an angle that is not a number), when its pitch or its roll is a
/// number other than 0; `None` for a level table top.
pub fn tilt_text(pitch: Option<f64>, roll: Option<f64>) -> Option<String> {
    let tilted = |v: Option<f64>| v.is_some_and(|v| v.is_finite() && v != 0.0);
    if !tilted(pitch) && !tilted(roll) {
        return None;
    }
    let degrees = |v: Option<f64>| {
        v.filter(|v| v.is_finite())
            .map_or_else(|| "–".to_owned(), angle)
    };
    Some(trf(
        "plateau : tangage {p}, roulis {r}",
        &[("p", degrees(pitch)), ("r", degrees(roll))],
    ))
}

/// The field of a control point in words: « X -40 → 40 · Y -40 → 32.5 mm ·
/// MLCX 14 / 40 paires ouvertes · 40.7 cm² » (jaws when it has some, at the
/// isocentre; « MLC 2 couches (28 + 29 paires), 6 + 7 ouvertes » for a
/// dual-layer MLC, the open pairs of each layer), « champ fermé », or why it
/// is not drawn.
pub fn field_text(a: &Result<Aperture, ApertureRefusal>) -> String {
    match a {
        Ok(a) if a.outlines.is_empty() => tr("champ fermé").to_owned(),
        Ok(a) => {
            let mut parts = device_parts(a);
            parts.push(format!("{:.1} cm²", a.area_mm2 / 100.0));
            parts.join(" · ")
        }
        Err(refusal) => aperture_refusal_text(refusal),
    }
}

/// The jaws and MLC of an open aperture in words: « X -40 → 40 · Y -40 →
/// 32.5 mm », « MLCX 14 / 40 paires ouvertes » (`field_text`).
fn device_parts(a: &Aperture) -> Vec<String> {
    let mut parts = Vec::new();
    if a.jaws {
        let [x1, x2, y1, y2] = a.rect.map(|v| short(v, 1));
        parts.push(format!("X {x1} → {x2} · Y {y1} → {y2} mm"));
    }
    match a.mlc.as_slice() {
        [] => {}
        [mlc] => parts.push(trf(
            "{kind} {open} / {pairs} paires ouvertes",
            &[
                ("kind", mlc.kind.key().to_owned()),
                ("open", mlc.open.to_string()),
                ("pairs", mlc.pairs.to_string()),
            ],
        )),
        layers => {
            let join = |f: fn(&MlcSummary) -> usize| {
                layers
                    .iter()
                    .map(|m| f(m).to_string())
                    .collect::<Vec<_>>()
                    .join(" + ")
            };
            parts.push(trf(
                "MLC {n} couches ({pairs} paires), {open} ouvertes",
                &[
                    ("n", layers.len().to_string()),
                    ("pairs", join(|m| m.pairs)),
                    ("open", join(|m| m.open)),
                ],
            ));
        }
    }
    parts
}

/// Why an aperture is not drawn, in words (`field_text`).
fn aperture_refusal_text(refusal: &ApertureRefusal) -> String {
    match refusal {
        ApertureRefusal::UnknownDevice(kind) => trf(
            "Dispositif {t} non pris en charge : champ non dessiné",
            &[("t", kind.clone())],
        ),
        ApertureRefusal::NoDevice => {
            tr("Aucun dispositif de limitation : champ non dessiné").to_owned()
        }
        ApertureRefusal::EnhancedDevices => {
            tr("Dispositifs en séquence enrichie, non lus : champ non dessiné").to_owned()
        }
        ApertureRefusal::Open(axis) => trf(
            "Champ non limité en {axis} : champ non dessiné",
            &[("axis", axis.to_string())],
        ),
        ApertureRefusal::TwoMlcs => tr("Deux MLC déclarés : champ non dessiné").to_owned(),
        ApertureRefusal::Unreadable(kind) => trf(
            "Positions {t} illisibles : champ non dessiné",
            &[("t", kind.key().to_owned())],
        ),
        ApertureRefusal::NotPhoton => {
            tr("Faisceau autre que photons : champ non dessiné").to_owned()
        }
        ApertureRefusal::NoRadiation => {
            tr("Type de rayonnement absent : champ non dessiné").to_owned()
        }
    }
}

/// The field of an electron beam in words: « applicateur ∩ insert · 28.1 cm² »
/// (« − protection » with shielding blocks), « champ fermé », or why it is
/// not drawn.
pub fn electron_field_text(f: &Result<ElectronField, ElectronRefusal>) -> String {
    match f {
        Ok(f) if f.aperture.outlines.is_empty() => tr("champ fermé").to_owned(),
        Ok(f) => {
            let mut what = match f.inserts.is_empty() {
                true => tr("applicateur").to_owned(),
                false => tr("applicateur ∩ insert").to_owned(),
            };
            if !f.shielding.is_empty() {
                what = format!("{what} − {}", tr("protection"));
            }
            format!("{what} · {:.1} cm²", f.aperture.area_mm2 / 100.0)
        }
        Err(ElectronRefusal::NoRadiation) => {
            tr("Type de rayonnement absent : champ non dessiné").to_owned()
        }
        Err(ElectronRefusal::NotElectron) => {
            tr("Faisceau autre qu'électrons : champ non dessiné").to_owned()
        }
        Err(ElectronRefusal::NoApplicator) => {
            tr("Applicateur absent ou illisible : champ non dessiné").to_owned()
        }
        Err(ElectronRefusal::Block(number)) => match number {
            Some(n) => trf(
                "Bloc {n} illisible : champ non dessiné",
                &[("n", n.to_string())],
            ),
            None => tr("Bloc illisible : champ non dessiné").to_owned(),
        },
    }
}

/// The field of a beam in words (`rtplan::field`): `field_text` of an
/// aperture, `electron_field_text` of an electron field.
pub fn beam_field_text(f: &Result<Field, FieldRefusal>) -> String {
    match f {
        Ok(Field::Aperture(a)) => field_text(&Ok(a.clone())),
        Ok(Field::Electron(e)) => electron_field_text(&Ok(e.clone())),
        Ok(Field::Applicator(f)) => applicator_field_text(f),
        Err(FieldRefusal::Aperture(r)) => field_text(&Err(r.clone())),
        Err(FieldRefusal::Electron(r)) => electron_field_text(&Err(r.clone())),
        Err(FieldRefusal::Applicator) => tr("Applicateur illisible : champ non dessiné").to_owned(),
    }
}

/// The field of a photon beam cut by its applicator in words: « X -20 → 20 ·
/// Y -20 → 20 mm ∩ applicateur · 3.1 cm² » (its jaws and MLC as in
/// `field_text`), « champ fermé ».
pub fn applicator_field_text(f: &ApplicatorField) -> String {
    let a = &f.aperture;
    if a.outlines.is_empty() {
        return tr("champ fermé").to_owned();
    }
    let mut parts = device_parts(a);
    let applicator = tr("applicateur");
    match parts.last_mut() {
        Some(last) => *last = format!("{last} ∩ {applicator}"),
        None => parts.push(applicator.to_owned()),
    }
    parts.push(format!("{:.1} cm²", a.area_mm2 / 100.0));
    parts.join(" · ")
}

/// An angle in degrees: `90°`, `181.5°`.
pub fn angle(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}°")
    } else {
        format!("{rounded:.1}°")
    }
}

/// The gantry of a beam: `0°`, or `181° → 179° (horaire)` for an arc.
pub fn gantry_text(beam: &Beam) -> String {
    match (beam.gantry_start, beam.gantry_stop) {
        (Some(a), Some(b)) if beam.is_arc() => {
            let direction = match beam.gantry_direction.trim().to_ascii_uppercase().as_str() {
                "CW" => tr("horaire"),
                _ => tr("antihoraire"),
            };
            format!("{} → {} ({direction})", angle(a), angle(b))
        }
        (Some(a), _) => angle(a),
        _ => "–".into(),
    }
}

/// Radiation and energy: `PHOTON 6 MV`, `ELECTRON 9 MeV`, `PROTON 150 MeV`;
/// for an ion beam with layers its particle and the range of their
/// energies, `PROTON 130–150 MeV`, `ION (Z 6, A 12) 120–290 MeV/u`.
pub fn radiation_text(beam: &Beam) -> String {
    if let Some(ion) = beam.ion_beam.as_ref().filter(|_| beam.ion) {
        let particle = particle_text(&ion.particle);
        return match ion.energy_range() {
            Some((lo, hi)) if lo == hi => {
                format!("{particle} {} {}", short(lo, 2), energy_unit(ion))
            }
            Some((lo, hi)) => format!(
                "{particle} {}–{} {}",
                short(lo, 2),
                short(hi, 2),
                energy_unit(ion)
            ),
            None => particle,
        };
    }
    let radiation = match beam.radiation.trim() {
        "" => tr("Rayonnement inconnu").to_owned(),
        r => r.to_owned(),
    };
    match beam.energy {
        Some(e) => {
            let unit = if beam.radiation.trim().eq_ignore_ascii_case("PHOTON") {
                "MV"
            } else {
                "MeV"
            };
            let value = if e.fract() == 0.0 {
                format!("{e:.0}")
            } else {
                format!("{e}")
            };
            format!("{radiation} {value} {unit}")
        }
        None => radiation,
    }
}

/// The particle of an ion beam: `PROTON`, `ION (Z 6, A 12, charge 6)` (what
/// the file gives), `MIXED_ION`, the Radiation Type as written otherwise.
pub fn particle_text(particle: &Particle) -> String {
    match particle {
        Particle::Ion {
            atomic_number,
            mass_number,
            charge_state,
        } => {
            let parts: Vec<String> = [
                atomic_number.map(|z| format!("Z {z}")),
                mass_number.map(|a| format!("A {a}")),
                charge_state.map(|q| trf("charge {q}", &[("q", q.to_string())])),
            ]
            .into_iter()
            .flatten()
            .collect();
            match parts.is_empty() {
                true => "ION".to_owned(),
                false => format!("ION ({})", parts.join(", ")),
            }
        }
        Particle::Other(other) if other.is_empty() => tr("Rayonnement inconnu").to_owned(),
        other => other.key().to_owned(),
    }
}

/// Scan Mode as written, its type after `MODULATED_SPEC`: `MODULATED_SPEC
/// (LINEAR)`; « absent » without one.
fn scan_mode_text(mode: &ScanMode) -> String {
    match mode {
        ScanMode::ModulatedSpec(kind) if !kind.is_empty() => format!("MODULATED_SPEC ({kind})"),
        ScanMode::Other(other) if other.is_empty() => tr("absent").to_owned(),
        other => other.key().to_owned(),
    }
}

/// The Primary Dosimeter Unit of a beam: its ion beam's for an ion beam.
fn dosimeter_unit(beam: &Beam) -> &DosimeterUnit {
    match beam.ion_beam.as_ref().filter(|_| beam.ion) {
        Some(ion) => &ion.dosimeter_unit,
        None => &beam.dosimeter_unit,
    }
}

/// A meterset in the Primary Dosimeter Unit of its beam: `200 MU`, `3.42 min`
/// (a Gamma Knife shot's time), `1.235e10 NP` (scientific from 10⁵), « 200 (sans unité) » without a unit, « 200
/// (unité XX inconnue) » for another one.
pub fn meterset_text(value: f64, unit: &DosimeterUnit) -> String {
    let v = if value.abs() >= 1e5 {
        format!("{value:.3e}")
    } else {
        short(value, if *unit == DosimeterUnit::Minute { 2 } else { 1 })
    };
    match unit {
        DosimeterUnit::Other(other) if other.trim().is_empty() => {
            trf("{v} (sans unité)", &[("v", v)])
        }
        DosimeterUnit::Other(other) => trf(
            "{v} (unité {u} inconnue)",
            &[("v", v), ("u", other.trim().to_owned())],
        ),
        unit => format!("{v} {}", unit.unit().unwrap_or_default()),
    }
}

/// The Beam Meterset of an ion beam: its Ion Beam's, else the fraction
/// group's.
fn ion_meterset(plan: &RtPlan, beam: &Beam, ion: &IonBeam) -> Option<f64> {
    ion.meterset
        .or_else(|| plan.beam_meterset(beam.number).and_then(|m| m.meterset))
        .filter(|m| m.is_finite())
}

/// The meterset of the header of a beam's row: `100.0 MU` for a photon or
/// electron beam in monitor units; else in the beam's Primary Dosimeter Unit
/// (`meterset_text`), never assumed to be MU; empty without one.
pub fn beam_meterset_text(plan: &RtPlan, beam: &Beam) -> String {
    match beam.ion_beam.as_ref().filter(|_| beam.ion) {
        Some(ion) => ion_meterset(plan, beam, ion)
            .map(|m| meterset_text(m, &ion.dosimeter_unit))
            .unwrap_or_default(),
        None => plan
            .beam_meterset(beam.number)
            .and_then(|m| m.meterset)
            .map(|m| match &beam.dosimeter_unit {
                DosimeterUnit::Mu => format!("{m:.1} MU"),
                unit => meterset_text(m, unit),
            })
            .unwrap_or_default(),
    }
}

/// The line of an ion beam (its particle and energies are `radiation_text`'s):
/// « 3 couches · 147 spots · mètres-set 200 MU · balayage MODULATED · snout
/// SNOUT-M · range shifter RS40 · DSA virtuelles 2000 / 1800 mm · DSA moyenne
/// 1900 mm » (lateral spreading devices, range modulators and ion blocks
/// counted, never drawn; « DSA virtuelles absentes » without them); `None`
/// for any other beam.
pub fn ion_text(plan: &RtPlan, beam: &Beam) -> Option<String> {
    let ion = beam.ion_beam.as_ref().filter(|_| beam.ion)?;
    let mut parts = Vec::new();
    parts.push(match ion.layers.len() {
        1 => tr("1 couche").to_owned(),
        n => trf("{n} couches", &[("n", n.to_string())]),
    });
    if ion.scan_mode.is_modulated() {
        parts.push(spots_text(ion.spot_count()));
    }
    if let Some(m) = ion_meterset(plan, beam, ion) {
        parts.push(trf(
            "mètres-set {m}",
            &[("m", meterset_text(m, &ion.dosimeter_unit))],
        ));
    }
    parts.push(trf(
        "balayage {mode}",
        &[("mode", scan_mode_text(&ion.scan_mode))],
    ));
    let named = |items: Vec<&str>, one: &'static str, several: &'static str| {
        let items: Vec<&str> = items.into_iter().filter(|s| !s.is_empty()).collect();
        match items.len() {
            0 => None,
            1 => Some(trf(one, &[("id", items[0].to_owned())])),
            _ => Some(trf(several, &[("id", items.join(", "))])),
        }
    };
    parts.extend(named(
        ion.snouts.iter().map(|s| s.id.trim()).collect(),
        "snout {id}",
        "snouts {id}",
    ));
    parts.extend(named(
        ion.range_shifters.iter().map(|r| r.id.trim()).collect(),
        "range shifter {id}",
        "range shifters {id}",
    ));
    for (n, text) in [
        (
            ion.lateral_spreading.len(),
            "{n} dispositif(s) d'étalement latéral",
        ),
        (ion.range_modulators.len(), "{n} modulateur(s) de parcours"),
        (ion.blocks.len(), "{n} bloc(s) d'ions, non dessiné(s)"),
    ] {
        if n > 0 {
            parts.push(trf(text, &[("n", n.to_string())]));
        }
    }
    match ion.virtual_sad {
        Some([x, y]) => {
            parts.push(trf(
                "DSA virtuelles {x} / {y} mm",
                &[("x", short(x, 1)), ("y", short(y, 1))],
            ));
            if x != y {
                parts.push(trf("DSA moyenne {d} mm", &[("d", short((x + y) / 2.0, 1))]));
            }
        }
        None => parts.push(tr("DSA virtuelles absentes").to_owned()),
    }
    Some(parts.join(" · "))
}

/// Energy layer `step` (bounded to the last) of an ion beam with layers, in
/// words: « couche 2 / 3 · 140 MeV · 49 spots · 26.7 MU · PC 3–4 »; `None`
/// for a beam without layers.
pub fn layer_text(beam: &Beam, step: usize) -> Option<String> {
    let layers = ion_layers(beam)?;
    let ion = beam.ion_beam.as_ref()?;
    let k = step.min(layers.len() - 1);
    let layer = &layers[k];
    let mut parts = vec![trf(
        "couche {k} / {n}",
        &[("k", (k + 1).to_string()), ("n", layers.len().to_string())],
    )];
    if let Some(e) = layer.energy_mev {
        parts.push(format!("{} {}", short(e, 2), energy_unit(ion)));
    }
    if ion.scan_mode.is_modulated() {
        parts.push(spots_text(layer.spot_count));
    }
    if let Some(m) = layer.meterset.filter(|m| m.is_finite()) {
        parts.push(meterset_text(m, &ion.dosimeter_unit));
    }
    let [a, b] = layer.control_points;
    parts.push(trf(
        "PC {k} / {n}",
        &[
            ("k", format!("{}–{}", a + 1, b + 1)),
            ("n", point_count(beam).to_string()),
        ],
    ));
    Some(parts.join(" · "))
}

/// A patient position in mm: `(0.0, -12.5, 64.0) mm`.
pub fn position_text(p: Vec3) -> String {
    format!("({:.1}, {:.1}, {:.1}) mm", p.x, p.y, p.z)
}

/// A dose in Gy: `60 Gy`, `2.25 Gy`.
pub fn gy_text(value: f64) -> String {
    let s = format!("{value:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} Gy")
}

/// The prescription of a plan: `60 Gy en 30 fractions (2 Gy/fraction)`.
pub fn prescription_text(plan: &RtPlan) -> Option<String> {
    let dose = plan.prescription()?;
    Some(match plan.fractions(None) {
        Some(n) => trf(
            "{d} en {n} fractions ({f}/fraction)",
            &[
                ("d", gy_text(dose)),
                ("n", n.to_string()),
                ("f", gy_text(dose / f64::from(n))),
            ],
        ),
        None => gy_text(dose),
    })
}

/// Approval Status in words.
pub fn approval_text(status: &str) -> String {
    match status.trim().to_ascii_uppercase().as_str() {
        "APPROVED" => tr("approuvé").to_owned(),
        "UNAPPROVED" => tr("non approuvé").to_owned(),
        "REJECTED" => tr("rejeté").to_owned(),
        "" => String::new(),
        other => other.to_owned(),
    }
}

/// The layers of a dual-layer MLC of a beam (`MLCX1`, `MLCX2`), in words:
/// « couche 1 : 28 paires à 500 mm de la source, couche 2 : 29 paires »
/// (the Source to Beam Limiting Device Distance of each, when given: shown,
/// not used); `None` without layer.
pub fn layers_text(beam: &Beam) -> Option<String> {
    let mut layers: Vec<&LimitingDevice> = beam
        .devices
        .iter()
        .filter(|d| d.kind.layer().is_some())
        .collect();
    layers.sort_by_key(|d| d.kind.layer());
    let parts: Vec<String> = layers
        .iter()
        .map(|d| {
            let n = d.kind.layer().unwrap_or(0).to_string();
            let pairs = d.pairs.to_string();
            match d.source_distance.filter(|v| v.is_finite()) {
                Some(distance) => trf(
                    "couche {n} : {pairs} paires à {d} mm de la source",
                    &[("n", n), ("pairs", pairs), ("d", short(distance, 1))],
                ),
                None => trf("couche {n} : {pairs} paires", &[("n", n), ("pairs", pairs)]),
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// What the plan's SOP class says, when it is a private class read as an
/// RT Plan: « classe privée Varian lue comme un RT Plan (1.2.246.352.70.1.70) ».
pub fn class_text(plan: &RtPlan) -> Option<String> {
    match plan.class {
        PlanClass::RtPlan | PlanClass::RtIonPlan => None,
        PlanClass::VarianHalcyon => Some(trf(
            "classe privée Varian lue comme un RT Plan ({uid})",
            &[("uid", plan.class.uid().to_owned())],
        )),
    }
}

/// Accessories of a beam: `1 filtre en coin, 2 caches`; empty without any
/// (the blocks counted only when their sequence is not read: else
/// `applicator_text` or `blocks_text` say them).
pub fn accessories_text(beam: &Beam) -> String {
    let blocks = match beam.accessories.blocks.is_empty() {
        true => beam.blocks,
        false => 0,
    };
    [
        (beam.wedges, "filtre(s) en coin"),
        (beam.compensators, "compensateur(s)"),
        (beam.boli, "bolus"),
        (blocks, "cache(s)"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {}", tr(what)))
    .collect::<Vec<_>>()
    .join(", ")
}

/// The applicator of a beam, in words: « Applicateur A10 (100 mm), insert »
/// (« 100 × 60 mm » for a rectangle, « ⌀ 60 mm » for a circle, « ouverture
/// illisible » without a readable one; « , insert » and « , protection »
/// with the APERTURE and SHIELDING blocks of an electron beam); `None`
/// without applicator.
pub fn applicator_text(beam: &Beam) -> Option<String> {
    let a = beam.accessories.applicator.as_ref()?;
    let size = match a.shape {
        Some(ApplicatorShape::Square(side)) => format!("{} mm", short(side, 1)),
        Some(ApplicatorShape::Rectangle(x, y)) => {
            format!("{} × {} mm", short(x, 1), short(y, 1))
        }
        Some(ApplicatorShape::Circle(d)) => format!("⌀ {} mm", short(d, 1)),
        None => tr("ouverture illisible").to_owned(),
    };
    let id = [a.id.trim(), a.kind.key()]
        .into_iter()
        .find(|s| !s.is_empty());
    let mut text = match id {
        Some(id) => trf(
            "Applicateur {id} ({size})",
            &[("id", id.to_owned()), ("size", size)],
        ),
        None => trf("Applicateur ({size})", &[("size", size)]),
    };
    if beam.radiation.trim().eq_ignore_ascii_case("ELECTRON") && !beam.ion {
        let has = |kind: BlockType| beam.accessories.blocks.iter().any(|b| b.kind == kind);
        if has(BlockType::Aperture) {
            text = format!("{text}, {}", tr("insert"));
        }
        if has(BlockType::Shielding) {
            text = format!("{text}, {}", tr("protection"));
        }
    }
    Some(text)
}

/// The blocks of a beam other than electrons (read, not drawn), in words:
/// « Bloc APERTURE, 12 points, Bloc SHIELDING, points illisibles »; `None`
/// without block or for an electron beam (`applicator_text` says its insert).
pub fn blocks_text(beam: &Beam) -> Option<String> {
    let electron = beam.radiation.trim().eq_ignore_ascii_case("ELECTRON") && !beam.ion;
    if electron || beam.accessories.blocks.is_empty() {
        return None;
    }
    Some(
        beam.accessories
            .blocks
            .iter()
            .map(|b| {
                let kind = match b.kind.key() {
                    "" => "?".to_owned(),
                    k => k.to_owned(),
                };
                match b.outline.len() {
                    0 => trf("Bloc {kind}, points illisibles", &[("kind", kind)]),
                    n => trf(
                        "Bloc {kind}, {n} points",
                        &[("kind", kind), ("n", n.to_string())],
                    ),
                }
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::i18n::{Lang, set_lang};
    use oxideviewer_core::rtplan::{
        BeamIssue, ControlPoint, DevicePositions, DeviceType, DoseReference, FractionGroup,
        LimitingDevice, PatientSetup, ReferencedBeam, RtPlanContext, aperture, decode_rtplan,
        encode_rtplan,
    };

    fn beam(gantry: (f64, f64), direction: &str) -> Beam {
        Beam {
            number: Some(1),
            name: "AP".into(),
            radiation: "PHOTON".into(),
            energy: Some(6.0),
            gantry_start: Some(gantry.0),
            gantry_stop: Some(gantry.1),
            gantry_direction: direction.into(),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            ..Beam::default()
        }
    }

    #[test]
    fn beam_texts() {
        set_lang(Lang::Fr);
        assert_eq!(gantry_text(&beam((0.0, 0.0), "NONE")), "0°");
        assert_eq!(
            gantry_text(&beam((181.0, 179.0), "CW")),
            "181° → 179° (horaire)"
        );
        assert_eq!(
            gantry_text(&beam((10.5, 350.0), "CC")),
            "10.5° → 350° (antihoraire)"
        );
        assert_eq!(radiation_text(&beam((0.0, 0.0), "NONE")), "PHOTON 6 MV");
        let proton = Beam {
            radiation: "PROTON".into(),
            energy: Some(150.5),
            ..Beam::default()
        };
        assert_eq!(radiation_text(&proton), "PROTON 150.5 MeV");
        assert_eq!(
            accessories_text(&Beam {
                wedges: 1,
                blocks: 2,
                ..Beam::default()
            }),
            "1 filtre(s) en coin, 2 cache(s)"
        );
        assert_eq!(accessories_text(&Beam::default()), "");
        assert_eq!(
            position_text(Vec3::new(0.0, -12.25, 64.0)),
            "(0.0, -12.2, 64.0) mm"
        );
    }

    #[test]
    fn prescription_and_status() {
        set_lang(Lang::Fr);
        let plan = RtPlan {
            dose_references: vec![DoseReference {
                kind: "TARGET".into(),
                target_prescription_dose: Some(60.0),
                ..DoseReference::default()
            }],
            fraction_groups: vec![FractionGroup {
                fractions_planned: Some(30),
                ..FractionGroup::default()
            }],
            ..RtPlan::default()
        };
        assert_eq!(
            prescription_text(&plan).as_deref(),
            Some("60 Gy en 30 fractions (2 Gy/fraction)")
        );
        assert_eq!(gy_text(2.25), "2.25 Gy");
        assert_eq!(approval_text("APPROVED"), "approuvé");
        assert_eq!(approval_text(""), "");
        assert_eq!(prescription_text(&RtPlan::default()), None);
    }

    #[test]
    fn isocentre_marks() {
        let mut plan = RtPlan {
            label: "P".into(),
            ..RtPlan::default()
        };
        plan.beams = vec![beam((0.0, 0.0), "NONE")];
        // Without a patient setup: no axis, never a guessed one.
        assert_eq!(
            marks_of(&plan),
            vec![PlanMark {
                position: Vec3::new(0.0, 0.0, 64.0),
                label: "ISO · P".into(),
                beams: "AP".into(),
                axes: vec![],
            }]
        );
        plan.patient_setups = vec![oxideviewer_core::rtplan::PatientSetup {
            number: Some(1),
            position: "HFS".into(),
        }];
        let axes = &marks_of(&plan)[0].axes;
        assert_eq!(axes.len(), 1);
        assert!((axes[0].directions[0] - Vec3::new(0.0, -1.0, 0.0)).norm() < 1e-9);
        assert!(!axes[0].arc);
        let mut second = beam((90.0, 90.0), "NONE");
        second.name = "LAT".into();
        second.isocenter = Some(Vec3::new(30.0, 0.0, 64.0));
        plan.beams.push(second);
        let marks = marks_of(&plan);
        assert_eq!(marks[1].label, "ISO 2 · P");
    }

    /// Frame of reference of the seed's plan in these tests.
    pub(crate) const FRAME: &str = "1.2.826.0.1.3680043.10.1.7";
    /// SOP Instance UID of the seed's plan in these tests.
    pub(crate) const SOP: &str = "1.2.826.0.1.3680043.10.1.9";

    /// Beam limiting devices of a beam of the seed's plan and its first control point (the
    /// others inherit them): jaws `(type, [side 1, side 2])` and, for « AP », an `MLCX` of 40
    /// pairs of 5 mm (boundaries −100 + 5k) whose pairs 13 to 26 open on a disc of 35 mm.
    fn devices(jaws: &[(DeviceType, [f64; 2])], mlc: bool) -> (Vec<LimitingDevice>, ControlPoint) {
        let mut devices: Vec<LimitingDevice> = jaws
            .iter()
            .map(|&(kind, _)| LimitingDevice {
                kind,
                pairs: 1,
                boundaries: Vec::new(),
                source_distance: None,
            })
            .collect();
        let mut positions: Vec<DevicePositions> = jaws
            .iter()
            .map(|&(kind, sides)| DevicePositions {
                kind,
                positions: Some(sides.into()),
            })
            .collect();
        if mlc {
            let half = [
                18.5, 24.5, 29.0, 32.0, 34.0, 35.0, 35.0, 35.0, 35.0, 34.0, 32.0, 29.0, 24.5, 18.5,
            ];
            let (mut bank1, mut bank2) = (vec![0.0; 40], vec![0.0; 40]);
            for (j, w) in half.iter().enumerate() {
                bank1[13 + j] = -w;
                bank2[13 + j] = *w;
            }
            devices.push(LimitingDevice {
                kind: DeviceType::MlcX,
                pairs: 40,
                boundaries: (0..=40).map(|k| -100.0 + 5.0 * f64::from(k)).collect(),
                source_distance: None,
            });
            positions.push(DevicePositions {
                kind: DeviceType::MlcX,
                positions: Some(bank1.into_iter().chain(bank2).collect()),
            });
        }
        let first = ControlPoint {
            devices: positions,
            ..ControlPoint::default()
        };
        (devices, first)
    }

    /// The seed's plan (`tools/seed` `generate_rtplan`) read back from its file: HFS, isocentre
    /// (0, 0, 64), SAD 1000; « AP » (gantry 0, `ASYMX` [−40, 40], `ASYMY` [−40, 32.5], the MLC
    /// disc; 100 MU), « LAT G » (gantry 90, collimator 90, `ASYMX` [−50, 50], `ASYMY` [−30, 70];
    /// 100 MU), « Arc » (181° → 179° clockwise, 37 points, `X` and `Y` [−40, 40]; 200 MU).
    pub(crate) fn seed_plan() -> RtPlan {
        let beam = |number: i32, name: &str, gantry: (f64, f64), direction: &str| Beam {
            number: Some(number),
            name: name.into(),
            kind: if direction == "NONE" {
                "STATIC"
            } else {
                "DYNAMIC"
            }
            .into(),
            radiation: "PHOTON".into(),
            delivery: "TREATMENT".into(),
            patient_setup: Some(1),
            source_axis_distance: Some(1000.0),
            energy: Some(6.0),
            gantry_start: Some(gantry.0),
            gantry_stop: Some(gantry.1),
            gantry_direction: direction.into(),
            collimator: Some(0.0),
            couch: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            ..Beam::default()
        };
        let with = |beam: Beam, jaws: &[(DeviceType, [f64; 2])], mlc: bool| {
            let (devices, first) = devices(jaws, mlc);
            Beam {
                devices,
                points: vec![first],
                ..beam
            }
        };
        use DeviceType::{AsymX, AsymY, X, Y};
        let plan = RtPlan {
            sop_uid: SOP.into(),
            label: "Plan fantôme".into(),
            fraction_groups: vec![FractionGroup {
                number: Some(1),
                fractions_planned: Some(30),
                beams: [(1, 100.0), (2, 100.0), (3, 200.0)]
                    .into_iter()
                    .map(|(number, mu)| ReferencedBeam {
                        number: Some(number),
                        meterset: Some(mu),
                        dose: None,
                    })
                    .collect(),
                ..FractionGroup::default()
            }],
            patient_setups: vec![PatientSetup {
                number: Some(1),
                position: "HFS".into(),
            }],
            beams: vec![
                with(
                    beam(1, "AP", (0.0, 0.0), "NONE"),
                    &[(AsymX, [-40.0, 40.0]), (AsymY, [-40.0, 32.5])],
                    true,
                ),
                with(
                    Beam {
                        collimator: Some(90.0),
                        ..beam(2, "LAT G", (90.0, 90.0), "NONE")
                    },
                    &[(AsymX, [-50.0, 50.0]), (AsymY, [-30.0, 70.0])],
                    false,
                ),
                with(
                    beam(3, "Arc", (181.0, 179.0), "CW"),
                    &[(X, [-40.0, 40.0]), (Y, [-40.0, 40.0])],
                    false,
                ),
            ],
            ..RtPlan::default()
        };
        let ctx = RtPlanContext {
            frame_of_reference_uid: FRAME.into(),
            ..RtPlanContext::default()
        };
        decode_rtplan(&encode_rtplan(&plan, &ctx).unwrap()).unwrap()
    }

    /// `plan` as the only plan of a scene, shown, without hidden beams.
    fn input<'a>(plan: &'a RtPlan, hidden: &'a [Option<i32>]) -> PlanInput<'a> {
        PlanInput {
            sop: SOP,
            plan,
            shown: true,
            hidden,
            envelopes: &[],
        }
    }

    #[track_caller]
    fn assert_near(a: Vec3, b: Vec3, tolerance: f64) {
        assert!((a - b).norm() <= tolerance, "{a:?} ≠ {b:?} (± {tolerance})");
    }

    /// `point` of every beam of the plan's isocentre marks, in order: (name, colour).
    fn colours_2d(plan: &RtPlan) -> Vec<(String, &'static str)> {
        marks_of(plan)
            .into_iter()
            .flat_map(|m| m.axes)
            .map(|a| (a.name.clone(), beam_color(a.rank)))
            .collect()
    }

    fn colours_3d(beams: &[Beam3d]) -> Vec<(String, &'static str)> {
        beams.iter().map(|b| (b.name.clone(), b.color)).collect()
    }

    #[test]
    fn scene_of_the_seed() {
        let plan = seed_plan();
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        let names: Vec<&str> = beams.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["AP", "LAT G", "Arc"]);
        // The colours of the 2D, at the rank of the beam among those of its isocentre.
        assert_eq!(
            beams.iter().map(|b| b.color).collect::<Vec<_>>(),
            (0..3).map(beam_color).collect::<Vec<_>>()
        );
        assert_eq!(colours_3d(&beams), colours_2d(&plan));
        let [ap, lat, arc] = &beams[..] else {
            unreachable!()
        };
        assert_eq!((ap.plan.as_str(), ap.number), (SOP, Some(1)));
        assert!(!ap.selected && !ap.arc && ap.treatment);
        assert_eq!((ap.point, ap.points), (0, 2));
        assert_near(ap.frame.source, Vec3::new(0.0, -1000.0, 64.0), 1e-6);
        assert_near(lat.frame.source, Vec3::new(1000.0, 0.0, 64.0), 1e-6);
        assert_near(arc.frame.source, Vec3::new(-17.452, 999.848, 64.0), 1e-3);
        // A static beam: one field, at the shown point.
        assert_eq!(ap.fields.len(), 1);
        let (k, frame, field) = &ap.fields[0];
        assert_eq!((*k, frame), (0, &ap.frame));
        let field = field.as_ref().unwrap().aperture();
        assert!((field.area_mm2 - 4067.5).abs() < 1e-6, "{}", field.area_mm2);
        assert_eq!(field.outlines[0].len(), 44);
        assert!(ap.fan.is_empty() && lat.fan.is_empty());
        // The arc: its fields at its first and last points, its fan of 73 axes.
        assert!(arc.arc);
        assert_eq!((arc.point, arc.points), (0, 37));
        let points: Vec<usize> = arc.fields.iter().map(|f| f.0).collect();
        assert_eq!(points, [0, 36]);
        assert!(arc.fields.iter().all(|f| f.2.is_ok()));
        assert_eq!(arc.fan.len(), 73);
        assert_near(arc.fan[0].source, arc.frame.source, 1e-9);
        // Another frame of reference, none, or the plan hidden: nothing.
        assert!(scene_3d(&[input(&plan, &[])], Some("1.2.3"), None, 0).is_empty());
        assert!(scene_3d(&[input(&plan, &[])], None, None, 0).is_empty());
        let hidden_plan = PlanInput {
            shown: false,
            ..input(&plan, &[])
        };
        assert!(scene_3d(&[hidden_plan], Some(FRAME), None, 0).is_empty());
        // A hidden beam: the others, in their colours.
        let beams = scene_3d(&[input(&plan, &[Some(2)])], Some(FRAME), None, 0);
        assert_eq!(
            colours_3d(&beams),
            [
                ("AP".to_owned(), beam_color(0)),
                ("Arc".to_owned(), beam_color(2))
            ]
        );
    }

    #[test]
    fn the_chosen_beam_shows_its_point() {
        let plan = seed_plan();
        let chosen = (SOP.to_owned(), Some(3));
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), Some(&chosen), 18);
        let arc = &beams[2];
        assert!(arc.selected && !beams[0].selected);
        assert_eq!(arc.point, 18);
        assert_near(arc.frame.source, Vec3::new(0.0, -1000.0, 64.0), 1e-6);
        let points: Vec<usize> = arc.fields.iter().map(|f| f.0).collect();
        assert_eq!(points, [0, 18, 36]);
        // The others at their first point; a point past the last: the last.
        assert_eq!(beams[0].point, 0);
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), Some(&chosen), 99);
        assert_eq!(beams[2].point, 36);
        let points: Vec<usize> = beams[2].fields.iter().map(|f| f.0).collect();
        assert_eq!(points, [0, 36]);
    }

    #[test]
    fn tilted_table_tops_are_drawn() {
        use oxideviewer_core::rtplan::{TableTop, beam_axes_on};
        set_lang(Lang::Fr);
        // LAT G on a table top pitched by 3° and rolled by −2°, its support
        // at 20°: drawn in 3D and in 2D through the whole chain.
        let mut plan = seed_plan();
        plan.beams[1].couch = Some(20.0);
        for p in &mut plan.beams[1].points {
            p.couch = Some(20.0);
            p.table_pitch = Some(3.0);
            p.table_roll = Some(-2.0);
        }
        let table = TableTop {
            support: 20.0,
            eccentric: 0.0,
            pitch: 3.0,
            roll: -2.0,
        };
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        assert_eq!(
            beams.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            ["AP", "LAT G", "Arc"]
        );
        let lat = &beams[1].frame;
        assert_eq!(lat.axes, beam_axes_on("HFS", 90.0, 90.0, table).unwrap());
        // The reference chain (`chain_reference.py`, case 3 without the
        // collimator): source → isocentre.
        let z = Vec3::new(0.939744884721, 0.014905752432, -0.341551416606);
        assert!((lat.axes.z - z).norm() < 1e-9);
        let axis = marks_of(&plan)[0]
            .axes
            .iter()
            .find(|a| a.name == "LAT G")
            .cloned()
            .unwrap();
        assert!((axis.directions[0] - z).norm() < 1e-9);
        // Nothing refused nor assumed; the point and the banner say the tilt.
        assert!(beam_notes(&plan, &plan.beams[1], 0).is_empty());
        assert_eq!(bev_refusal(&plan, &plan.beams[1]), None);
        assert_eq!(
            point_text(&plan, &plan.beams[1], 0),
            "PC 1 / 2 · bras 90° · coll. 90° · table 20° · plateau : tangage 3°, roulis -2° · poids 0 (0 UM)"
        );
        let view = BevView {
            plan: SOP.into(),
            beam: Some(2),
        };
        let target =
            bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        assert_eq!(
            bev_banner(&target),
            "Vue du faisceau · LAT G · Plan fantôme — bras 90°, coll. 90°, table 20°, plateau : tangage 3°, roulis -2° · PC 1 / 2 · DSA 1000 mm"
        );
        assert_eq!(
            tilt_text(Some(0.0), Some(2.5)).as_deref(),
            Some("plateau : tangage 0°, roulis 2.5°")
        );
        assert_eq!(
            tilt_text(Some(f64::NAN), Some(1.0)).as_deref(),
            Some("plateau : tangage –, roulis 1°")
        );
        // A level table top says nothing.
        assert_eq!(tilt_text(Some(0.0), Some(0.0)), None);
        assert_eq!(tilt_text(None, None), None);
        assert_eq!(tilt_text(Some(f64::NAN), None), None);
        assert!(!point_text(&seed_plan(), &seed_plan().beams[1], 0).contains("plateau"));
        set_lang(Lang::En);
        assert_eq!(
            tilt_text(Some(3.0), Some(-2.0)).as_deref(),
            Some("table top: pitch 3°, roll -2°")
        );
        set_lang(Lang::De);
        assert_eq!(
            tilt_text(Some(3.0), Some(-2.0)).as_deref(),
            Some("Tischplatte: Nickwinkel 3°, Rollwinkel -2°")
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn excluded_beams_keep_their_2d_axis() {
        let mut plan = seed_plan();
        // LAT G on a tilted gantry: left out. The arc an ion beam: drawn (an
        // ion beam has a frame since BF-16), at 1000 mm without virtual SADs.
        plan.beams[1].points[0].gantry_pitch = Some(1.5);
        plan.beams[2].ion = true;
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        assert_eq!(
            beams.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            ["AP", "Arc"]
        );
        assert_eq!(beams[1].frame.ion_source, Some(IonSource::Absent));
        // The 2D keeps the ion beam's axis, from the summary, but not the tilted gantry's: its
        // axis would be drawn without the pitch. The colours of the 2D and the 3D still agree.
        let axes: Vec<String> = marks_of(&plan)[0]
            .axes
            .iter()
            .map(|a| a.name.clone())
            .collect();
        assert_eq!(axes, ["AP", "Arc"]);
        assert_eq!(colours_3d(&beams), colours_2d(&plan));
        assert_eq!(beam_axis(&plan, &plan.beams[1]), None);
        // Tilted at its second point only: drawn in 3D at the first, never in 2D.
        let mut plan = seed_plan();
        plan.beams[1].points[1].gantry_pitch = Some(-2.0);
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        assert_eq!(beams.len(), 3);
        assert!(marks_of(&plan)[0].axes.iter().all(|a| a.name != "LAT G"));
        set_lang(Lang::Fr);
        assert_eq!(
            beam_notes(&plan, &plan.beams[1], 0),
            ["Bras incliné (tangage -2°) : non dessiné en 2D"]
        );
        assert_eq!(
            beam_notes(&plan, &plan.beams[1], 1),
            ["Bras incliné (tangage -2°) : non dessiné en 2D ni en 3D"]
        );
        set_lang(Lang::En);
        assert_eq!(
            beam_notes(&plan, &plan.beams[1], 0),
            ["Tilted gantry (pitch -2°): not drawn in 2D"]
        );
        assert_eq!(
            beam_notes(&plan, &plan.beams[1], 1),
            ["Tilted gantry (pitch -2°): not drawn in 2D nor in 3D"]
        );
        set_lang(Lang::De);
        assert_eq!(
            beam_notes(&plan, &plan.beams[1], 1),
            ["Geneigte Gantry (Nickwinkel -2°): weder in 2D noch in 3D gezeichnet"]
        );
        set_lang(Lang::Fr);
        // A setup beam: neither in 2D nor in 3D.
        let mut plan = seed_plan();
        plan.beams[0].delivery = "SETUP".into();
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        assert_eq!(
            beams.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            ["LAT G", "Arc"]
        );
        assert_eq!(colours_3d(&beams), colours_2d(&plan));
        // An unknown patient position: nothing in 3D, no axis in 2D.
        let mut plan = seed_plan();
        plan.patient_setups[0].position = "XXX".into();
        assert!(scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0).is_empty());
        assert!(marks_of(&plan)[0].axes.is_empty());
    }

    #[test]
    fn unknown_device_keeps_the_axis() {
        let mut plan = seed_plan();
        plan.beams[0]
            .issues
            .push(BeamIssue::UnknownDevice("MLCY1".into()));
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        assert_eq!(beams.len(), 3);
        assert_eq!(
            beams[0].fields[0].2,
            Err(FieldRefusal::Aperture(ApertureRefusal::UnknownDevice(
                "MLCY1".into()
            )))
        );
        assert_near(beams[0].frame.source, Vec3::new(0.0, -1000.0, 64.0), 1e-6);
    }

    #[test]
    fn two_isocentres_keep_their_colours() {
        let mut plan = seed_plan();
        let other = Vec3::new(30.0, 0.0, 64.0);
        plan.beams[1].isocenter = Some(other);
        for p in &mut plan.beams[1].points {
            p.isocenter = Some(other);
        }
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        // AP and the arc share the first isocentre, LAT G is the first of the second.
        assert_eq!(
            colours_3d(&beams),
            [
                ("AP".to_owned(), beam_color(0)),
                ("LAT G".to_owned(), beam_color(0)),
                ("Arc".to_owned(), beam_color(1))
            ]
        );
        let mut by_name = colours_2d(&plan);
        by_name.sort();
        let mut drawn = colours_3d(&beams);
        drawn.sort();
        assert_eq!(drawn, by_name);
        assert_near(beams[1].frame.isocenter, other, 1e-9);
    }

    #[test]
    fn hidden_beams_leave_the_2d_marks() {
        let plans = Plans::new();
        let plan = seed_plan();
        let loaded = LoadedPlan {
            sop_uid: SOP.into(),
            series_uid: "1.2.3.9".into(),
            envelopes: envelopes(&plan),
            plan: Arc::new(plan),
            shown: RwSignal::new(true),
            hidden_beams: RwSignal::new(Vec::new()),
        };
        plans.insert(loaded.clone());
        let axes = |plans: &Plans| -> Vec<(String, &'static str)> {
            plans
                .marks(Some(FRAME))
                .into_iter()
                .flat_map(|m| m.axes)
                .map(|a| (a.name.clone(), beam_color(a.rank)))
                .collect()
        };
        assert_eq!(axes(&plans).len(), 3);
        loaded.hidden_beams.set(vec![Some(2)]);
        // The others keep their colours.
        assert_eq!(
            axes(&plans),
            [
                ("AP".to_owned(), beam_color(0)),
                ("Arc".to_owned(), beam_color(2))
            ]
        );
        assert_eq!(plans.marks(Some(FRAME)).len(), 1);
        assert_eq!(
            plans
                .scene_3d(Some(FRAME))
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            ["AP", "Arc"]
        );
    }

    #[test]
    fn select_resets_the_point() {
        let plans = Plans::new();
        plans.select(SOP, Some(3));
        plans.set_point(18, 37);
        assert_eq!(plans.point().get_untracked(), 18);
        // The same beam again keeps it; another beam, another plan or none resets it.
        plans.select(SOP, Some(3));
        assert_eq!(plans.point().get_untracked(), 18);
        plans.select(SOP, Some(1));
        assert_eq!(plans.point().get_untracked(), 0);
        plans.select(SOP, Some(3));
        plans.set_point(5, 37);
        plans.select("other", Some(3));
        assert_eq!(plans.point().get_untracked(), 0);
        plans.set_point(5, 37);
        plans.remove("other");
        assert_eq!(plans.selected().get_untracked(), None);
        assert_eq!(plans.point().get_untracked(), 0);
    }

    #[test]
    fn set_point_is_bounded() {
        let plans = Plans::new();
        plans.set_point(40, 37);
        assert_eq!(plans.point().get_untracked(), 36);
        plans.set_point(1, 2);
        assert_eq!(plans.point().get_untracked(), 1);
        plans.set_point(3, 0);
        assert_eq!(plans.point().get_untracked(), 0);
    }

    #[test]
    fn bev_target_follows_the_point() {
        let plan = seed_plan();
        let arc = BevView {
            plan: SOP.into(),
            beam: Some(3),
        };
        let target =
            bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &arc, 18).unwrap();
        assert_eq!(
            (target.plan.as_str(), target.number, target.name.as_str()),
            (SOP, Some(3), "Arc")
        );
        assert_eq!(target.plan_label, "Plan fantôme");
        // The colour of its 3D lines and 2D axis.
        assert_eq!(target.color, beam_color(2));
        assert_eq!((target.point, target.points), (18, 37));
        assert_near(target.frame.source, Vec3::new(0.0, -1000.0, 64.0), 1e-6);
        assert!((target.half_mm - 100.0).abs() < 1e-9);
        assert!((target.field.as_ref().unwrap().aperture().area_mm2 - 6400.0).abs() < 1e-6);
        // LAT G: the field reaches 70 mm along the gantry's Y axis.
        let lat = BevView {
            plan: SOP.into(),
            beam: Some(2),
        };
        let target =
            bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &lat, 0).unwrap();
        assert!((target.half_mm - 140.0).abs() < 1e-9);
        assert_eq!(target.points, 2);
        assert_eq!(target.color, beam_color(1));
        // A setup beam, absent from the 3D, has its beam's-eye view.
        let mut plan = seed_plan();
        plan.beams[0].delivery = "SETUP".into();
        let ap = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let target = bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &ap, 0).unwrap();
        assert_near(target.frame.source, Vec3::new(0.0, -1000.0, 64.0), 1e-6);
        assert!(
            scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0)
                .iter()
                .all(|b| b.name != "AP")
        );
    }

    #[test]
    fn bev_target_refusals() {
        set_lang(Lang::Fr);
        let plan = seed_plan();
        let ap = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let refused = |plans: &[PlanInput], frame: Option<&str>, bev: &BevView| {
            bev_target(plans, frame, Modality3d::Ct, bev, 0).unwrap_err()
        };
        // The plan removed.
        assert_eq!(
            refused(&[], Some(FRAME), &ap),
            "Vue du faisceau : le plan n'est plus chargé."
        );
        // Hidden.
        let hidden_plan = PlanInput {
            shown: false,
            ..input(&plan, &[])
        };
        assert_eq!(
            refused(&[hidden_plan], Some(FRAME), &ap),
            "Vue du faisceau : le plan est masqué."
        );
        // Its beam hidden, or not in the plan.
        assert_eq!(
            refused(&[input(&plan, &[Some(1)])], Some(FRAME), &ap),
            "Vue du faisceau : le faisceau est masqué."
        );
        let missing = BevView {
            plan: SOP.into(),
            beam: Some(7),
        };
        assert_eq!(
            refused(&[input(&plan, &[])], Some(FRAME), &missing),
            "Vue du faisceau : faisceau introuvable dans le plan."
        );
        // Another frame of reference, or none.
        for frame in [Some("1.2.3"), None] {
            assert_eq!(
                refused(&[input(&plan, &[])], frame, &ap),
                "Vue du faisceau : le plan n'est pas dans le repère de la CT."
            );
            // In the 3D of an MR, its frame of reference is the MR's.
            assert_eq!(
                bev_target(&[input(&plan, &[])], frame, Modality3d::Mr, &ap, 0).unwrap_err(),
                "Vue du faisceau : le plan n'est pas dans le repère de l'IRM."
            );
        }
        set_lang(Lang::En);
        assert_eq!(
            bev_target(&[input(&plan, &[])], None, Modality3d::Mr, &ap, 0).unwrap_err(),
            "Beam's eye view: the plan is not in the MR's frame of reference."
        );
        assert_eq!(
            refused(&[input(&plan, &[])], None, &ap),
            "Beam's eye view: the plan is not in the CT's frame of reference."
        );
        set_lang(Lang::De);
        assert_eq!(
            bev_target(&[input(&plan, &[])], None, Modality3d::Mr, &ap, 0).unwrap_err(),
            "Strahlansicht: Der Plan liegt nicht im Bezugssystem der MRT."
        );
        set_lang(Lang::Fr);
        // An unknown patient position.
        let mut unknown = seed_plan();
        unknown.patient_setups[0].position = "XXX".into();
        assert_eq!(
            refused(&[input(&unknown, &[])], Some(FRAME), &ap),
            "Vue du faisceau impossible : Position du patient inconnue (XXX)."
        );
    }

    #[test]
    fn b_key_enters_the_chosen_beam_else_the_first() {
        let plan = seed_plan();
        let view = |beam: i32| BevView {
            plan: SOP.into(),
            beam: Some(beam),
        };
        let plans = [input(&plan, &[])];
        // Nothing chosen: the first treatment beam the 3D draws.
        assert_eq!(bev_entry(&plans, Some(FRAME), None), Some(view(1)));
        // The chosen one, a setup beam too (not drawn in 3D, looked from).
        let lat = (SOP.to_owned(), Some(2));
        assert_eq!(bev_entry(&plans, Some(FRAME), Some(&lat)), Some(view(2)));
        let mut setup = seed_plan();
        setup.beams[2].delivery = "SETUP".into();
        let arc = (SOP.to_owned(), Some(3));
        assert_eq!(
            bev_entry(&[input(&setup, &[])], Some(FRAME), Some(&arc)),
            Some(view(3))
        );
        // A chosen beam that cannot be (hidden, of a plan gone): the first drawn.
        assert_eq!(
            bev_entry(&[input(&plan, &[Some(2)])], Some(FRAME), Some(&lat)),
            Some(view(1))
        );
        let gone = ("1.2.3".to_owned(), Some(1));
        assert_eq!(bev_entry(&plans, Some(FRAME), Some(&gone)), Some(view(1)));
        // Another frame of reference, a hidden plan: none.
        assert_eq!(bev_entry(&plans, Some("1.2.3"), Some(&lat)), None);
        let hidden = PlanInput {
            shown: false,
            ..input(&plan, &[])
        };
        assert_eq!(bev_entry(&[hidden], Some(FRAME), None), None);
    }

    #[test]
    fn arrows_step_the_beams_in_file_order() {
        let plan = seed_plan();
        let view = |beam: i32| BevView {
            plan: SOP.into(),
            beam: Some(beam),
        };
        let plans = [input(&plan, &[])];
        let step = |from: i32, by: i32| bev_step_beam(&plans, Some(FRAME), &view(from), by);
        // ↓ the next, ↑ the previous, in file order; bounded at both ends.
        assert_eq!(step(1, 1), Some(view(2)));
        assert_eq!(step(2, 1), Some(view(3)));
        assert_eq!(step(3, 1), None);
        assert_eq!(step(3, -1), Some(view(2)));
        assert_eq!(step(1, -1), None);
        assert_eq!(step(1, 0), None);
        // A hidden beam, a setup beam, a beam that cannot be looked from: skipped.
        let hidden = [input(&plan, &[Some(2)])];
        assert_eq!(
            bev_step_beam(&hidden, Some(FRAME), &view(1), 1),
            Some(view(3))
        );
        let mut odd = seed_plan();
        odd.beams[1].delivery = "SETUP".into();
        assert_eq!(
            bev_step_beam(&[input(&odd, &[])], Some(FRAME), &view(3), -1),
            Some(view(1))
        );
        odd.beams[0].ion = true;
        assert_eq!(
            bev_step_beam(&[input(&odd, &[])], Some(FRAME), &view(3), -1),
            None
        );
        // From a setup beam looked from: the treatment beams about it.
        assert_eq!(
            bev_step_beam(&[input(&odd, &[])], Some(FRAME), &view(2), 1),
            Some(view(3))
        );
        // A plan gone, a beam no longer in it, another frame: nowhere to go.
        assert_eq!(bev_step_beam(&[], Some(FRAME), &view(1), 1), None);
        assert_eq!(step(7, 1), None);
        assert_eq!(bev_step_beam(&plans, Some("1.2.3"), &view(1), 1), None);
    }

    #[test]
    fn arrows_step_the_points() {
        let plan = seed_plan();
        let arc = BevView {
            plan: SOP.into(),
            beam: Some(3),
        };
        let at = |point: usize| {
            bev_target(
                &[input(&plan, &[])],
                Some(FRAME),
                Modality3d::Ct,
                &arc,
                point,
            )
            .unwrap()
        };
        assert_eq!(at(18).stepped(1), Some(19));
        assert_eq!(at(18).stepped(-1), Some(17));
        // Bounded: nothing before the first or after the last.
        assert_eq!(at(0).stepped(-1), None);
        assert_eq!(at(36).stepped(1), None);
        assert_eq!(at(36).stepped(-1), Some(35));
        assert_eq!(at(18).stepped(0), None);
        // A static beam of two points.
        let ap = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let ap = bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &ap, 0).unwrap();
        assert_eq!(ap.stepped(1), Some(1));
        assert_eq!(ap.stepped(-1), None);
        assert_eq!(point_count(&plan.beams[2]), 37);
        assert_eq!(point_count(&Beam::default()), 1);
    }

    #[test]
    fn bev_banner_and_refusal() {
        set_lang(Lang::Fr);
        let plan = seed_plan();
        let ap = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let target = bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &ap, 0).unwrap();
        assert_eq!(
            bev_banner(&target),
            "Vue du faisceau · AP · Plan fantôme — bras 0°, coll. 0°, table 0° · PC 1 / 2 · DSA 1000 mm"
        );
        let lat = BevView {
            plan: SOP.into(),
            beam: Some(2),
        };
        let mut assumed =
            bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &lat, 0).unwrap();
        assumed.frame.sad_assumed = true;
        assert_eq!(
            bev_banner(&assumed),
            "Vue du faisceau · LAT G · Plan fantôme — bras 90°, coll. 90°, table 0° · PC 1 / 2 · DSA 1000 mm (supposée)"
        );
        assert_eq!(bev_refusal(&plan, &plan.beams[0]), None);
        let mut odd = seed_plan();
        odd.beams[1].points[0].gantry_pitch = Some(1.5);
        odd.beams[2].ion = true;
        assert_eq!(
            bev_refusal(&odd, &odd.beams[1]).as_deref(),
            Some("Vue du faisceau impossible : Bras incliné (tangage 1.5°).")
        );
        // An ion beam without virtual source-axis distances.
        assert_eq!(
            bev_refusal(&odd, &odd.beams[2]).as_deref(),
            Some("Vue du faisceau impossible : DSA virtuelles absentes.")
        );
        set_lang(Lang::En);
        assert_eq!(
            bev_banner(&assumed),
            "Beam's eye view · LAT G · Plan fantôme — gantry 90°, coll. 90°, couch 0° · CP 1 / 2 · SAD 1000 mm (assumed)"
        );
        assert_eq!(
            bev_refusal(&odd, &odd.beams[2]).as_deref(),
            Some("Beam's eye view unavailable: Virtual SADs missing.")
        );
        set_lang(Lang::Fr);
    }

    /// The seed's plan whose « AP » MLC is layer 1 of a dual-layer MLC (500 mm from the
    /// source), with a layer 2 of the same leaves offset by half a leaf (−2.5 mm, 410.5 mm
    /// from the source).
    pub(crate) fn dual_layer_plan() -> RtPlan {
        let mut plan = seed_plan();
        let ap = &mut plan.beams[0];
        ap.devices[2].kind = DeviceType::MlcX1;
        ap.devices[2].source_distance = Some(500.0);
        ap.points[0].devices[2].kind = DeviceType::MlcX1;
        let layer2 = LimitingDevice {
            kind: DeviceType::MlcX2,
            boundaries: ap.devices[2].boundaries.iter().map(|b| b - 2.5).collect(),
            source_distance: Some(410.5),
            ..ap.devices[2].clone()
        };
        ap.devices.push(layer2);
        let positions = DevicePositions {
            kind: DeviceType::MlcX2,
            ..ap.points[0].devices[2].clone()
        };
        ap.points[0].devices.push(positions);
        plan
    }

    #[test]
    fn dual_layer_texts() {
        set_lang(Lang::Fr);
        let plan = dual_layer_plan();
        let ap = &plan.beams[0];
        // Each half-leaf sub-band lets through the narrower of the two pairs covering it.
        assert_eq!(
            field_text(&aperture(ap, 0)),
            "X -40 → 40 · Y -40 → 32.5 mm · MLC 2 couches (40 + 40 paires), 14 + 14 ouvertes · 39.9 cm²"
        );
        assert_eq!(
            layers_text(ap).as_deref(),
            Some(
                "couche 1 : 40 paires à 500 mm de la source, couche 2 : 40 paires à 410.5 mm de la source"
            )
        );
        assert!(beam_notes(&plan, ap, 0).is_empty());
        assert_eq!(layers_text(&seed_plan().beams[0]), None);
        // A layer alone: its own type, no distance said without one.
        let mut single = seed_plan();
        single.beams[0].devices[2].kind = DeviceType::MlcX2;
        single.beams[0].points[0].devices[2].kind = DeviceType::MlcX2;
        assert_eq!(
            field_text(&aperture(&single.beams[0], 0)),
            "X -40 → 40 · Y -40 → 32.5 mm · MLCX2 14 / 40 paires ouvertes · 40.7 cm²"
        );
        assert_eq!(
            layers_text(&single.beams[0]).as_deref(),
            Some("couche 2 : 40 paires")
        );
        // Devices of the enhanced sequence only.
        let mut enhanced = seed_plan();
        enhanced.beams[1].devices.clear();
        enhanced.beams[1].points[0].devices.clear();
        enhanced.beams[1].issues = vec![BeamIssue::EnhancedDevices];
        assert_eq!(
            beam_notes(&enhanced, &enhanced.beams[1], 0),
            ["Dispositifs en séquence enrichie, non lus : champ non dessiné"]
        );
        // Varian's private class.
        assert_eq!(class_text(&plan), None);
        let halcyon = RtPlan {
            class: PlanClass::VarianHalcyon,
            ..plan.clone()
        };
        assert_eq!(
            class_text(&halcyon).as_deref(),
            Some("classe privée Varian lue comme un RT Plan (1.2.246.352.70.1.70)")
        );
        set_lang(Lang::En);
        assert_eq!(
            field_text(&aperture(ap, 0)),
            "X -40 → 40 · Y -40 → 32.5 mm · MLC 2 layers (40 + 40 pairs), 14 + 14 open · 39.9 cm²"
        );
        assert_eq!(
            layers_text(ap).as_deref(),
            Some(
                "layer 1: 40 pairs at 500 mm from the source, layer 2: 40 pairs at 410.5 mm from the source"
            )
        );
        assert_eq!(
            field_text(&Err(ApertureRefusal::EnhancedDevices)),
            "Devices in the enhanced sequence, not read: field not drawn"
        );
        assert_eq!(
            class_text(&halcyon).as_deref(),
            Some("Varian private class read as an RT Plan (1.2.246.352.70.1.70)")
        );
        set_lang(Lang::De);
        assert_eq!(
            field_text(&aperture(ap, 0)),
            "X -40 → 40 · Y -40 → 32.5 mm · MLC 2 Lagen (40 + 40 Paare), 14 + 14 offen · 39.9 cm²"
        );
        assert_eq!(
            layers_text(&single.beams[0]).as_deref(),
            Some("Lage 2: 40 Paare")
        );
        assert_eq!(
            field_text(&Err(ApertureRefusal::EnhancedDevices)),
            "Strahlbegrenzungen in erweiterter Sequenz, nicht gelesen: Feld nicht gezeichnet"
        );
        assert_eq!(
            class_text(&halcyon).as_deref(),
            Some("private Varian-Klasse als RT Plan gelesen (1.2.246.352.70.1.70)")
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn metersets_are_in_the_dosimeter_unit_of_their_beam() {
        set_lang(Lang::Fr);
        let mut plan = seed_plan();
        assert_eq!(beam_meterset_text(&plan, &plan.beams[2]), "200.0 MU");
        // A Gamma Knife shot of 3.42 minutes, never shown as monitor units.
        plan.beams[2].dosimeter_unit = DosimeterUnit::Minute;
        plan.fraction_groups[0].beams[2].meterset = Some(3.42);
        assert_eq!(beam_meterset_text(&plan, &plan.beams[2]), "3.42 min");
        assert!(
            point_text(&plan, &plan.beams[2], 18).ends_with("poids 0.5 (1.71 min)"),
            "{}",
            point_text(&plan, &plan.beams[2], 18)
        );
        // No unit in the file: none shown.
        plan.beams[2].dosimeter_unit = DosimeterUnit::Other(String::new());
        assert_eq!(
            beam_meterset_text(&plan, &plan.beams[2]),
            "3.4 (sans unité)"
        );
        assert!(
            point_text(&plan, &plan.beams[2], 18).ends_with("poids 0.5 (1.7 (sans unité))"),
            "{}",
            point_text(&plan, &plan.beams[2], 18)
        );
        // An ion beam's own unit, at its control points too.
        let mut ions = ion_plan();
        ions.beams[0].ion_beam.as_mut().unwrap().dosimeter_unit = DosimeterUnit::Np;
        let text = point_text(&ions, &ions.beams[0], 0);
        assert!(text.ends_with("NP)"), "{text}");
    }

    #[test]
    fn texts() {
        set_lang(Lang::Fr);
        let plan = seed_plan();
        let (ap, arc) = (&plan.beams[0], &plan.beams[2]);
        assert_eq!(
            point_text(&plan, arc, 18),
            "PC 19 / 37 · bras 0° · coll. 0° · table 0° · poids 0.5 (100 UM)"
        );
        assert_eq!(
            point_text(&plan, ap, 0),
            "PC 1 / 2 · bras 0° · coll. 0° · table 0° · poids 0 (0 UM)"
        );
        assert_eq!(
            field_text(&aperture(ap, 0)),
            "X -40 → 40 · Y -40 → 32.5 mm · MLCX 14 / 40 paires ouvertes · 40.7 cm²"
        );
        assert_eq!(
            field_text(&aperture(arc, 0)),
            "X -40 → 40 · Y -40 → 40 mm · 64.0 cm²"
        );
        let closed = Aperture {
            rect: [-40.0, 40.0, -40.0, 40.0],
            jaws: true,
            outlines: Vec::new(),
            area_mm2: 0.0,
            mlc: Vec::new(),
            layers: Vec::new(),
        };
        assert_eq!(field_text(&Ok(closed)), "champ fermé");
        let unknown = Err(ApertureRefusal::UnknownDevice("MLCY1".into()));
        assert_eq!(
            field_text(&unknown),
            "Dispositif MLCY1 non pris en charge : champ non dessiné"
        );
        assert!(beam_notes(&plan, ap, 0).is_empty());
        // The notes of the beams the 3D leaves out, or draws with assumptions.
        let mut odd = seed_plan();
        odd.beams[0].source_axis_distance = None;
        odd.beams[1].points[0].gantry_pitch = Some(1.5);
        odd.beams[2].ion = true;
        odd.beams[0]
            .issues
            .push(BeamIssue::UnknownDevice("MLCY1".into()));
        assert_eq!(
            beam_notes(&odd, &odd.beams[0], 0),
            [
                "DSA absente : 1000 mm supposés",
                "Dispositif MLCY1 non pris en charge : champ non dessiné"
            ]
        );
        assert_eq!(
            beam_notes(&odd, &odd.beams[1], 0),
            ["Bras incliné (tangage 1.5°) : non dessiné en 2D ni en 3D"]
        );
        // An ion beam: drawn, its virtual source-axis distances said, no field note.
        assert_eq!(
            beam_notes(&odd, &odd.beams[2], 0),
            ["DSA virtuelles absentes : pas de vue du faisceau"]
        );
        odd.beams[2].ion_beam = Some(oxideviewer_core::rtplan::IonBeam {
            virtual_sad: Some([2000.0, 1800.0]),
            ..Default::default()
        });
        assert_eq!(
            beam_notes(&odd, &odd.beams[2], 0),
            ["DSA virtuelles 2000 / 1800 mm : source à leur moyenne"]
        );
        assert_eq!(bev_refusal(&odd, &odd.beams[2]), None);
        // An angle some point gives but this one cannot read.
        let mut unread = seed_plan();
        unread.beams[2].points[18].collimator = None;
        unread.beams[2].points[18].unknown_angles = vec!["collimator"];
        assert_eq!(
            beam_notes(&unread, &unread.beams[2], 18),
            [
                "Angle du collimateur illisible ou absent au point de contrôle 19 : non dessiné en 3D"
            ]
        );
        // Angles no point gives: 0° said.
        let bare = Beam {
            radiation: "ELECTRON".into(),
            gantry_start: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            source_axis_distance: Some(1000.0),
            ..Beam::default()
        };
        let mut lone = seed_plan();
        lone.beams = vec![bare.clone()];
        assert_eq!(
            beam_notes(&lone, &bare, 0),
            [
                "Angle du collimateur absent : 0° supposé",
                "Angle de la table absent : 0° supposé",
                "Angle excentrique du plateau absent : 0° supposé",
                "Applicateur absent ou illisible : champ non dessiné"
            ]
        );
        set_lang(Lang::En);
        assert_eq!(
            point_text(&plan, arc, 18),
            "CP 19 / 37 · gantry 0° · coll. 0° · couch 0° · weight 0.5 (100 MU)"
        );
        assert_eq!(
            field_text(&aperture(ap, 0)),
            "X -40 → 40 · Y -40 → 32.5 mm · MLCX 14 / 40 pairs open · 40.7 cm²"
        );
        assert_eq!(
            field_text(&unknown),
            "Device MLCY1 not supported: field not drawn"
        );
        assert_eq!(
            beam_notes(&odd, &odd.beams[0], 0),
            [
                "SAD missing: 1000 mm assumed",
                "Device MLCY1 not supported: field not drawn"
            ]
        );
        assert_eq!(
            beam_notes(&odd, &odd.beams[1], 0),
            ["Tilted gantry (pitch 1.5°): not drawn in 2D nor in 3D"]
        );
        assert_eq!(
            beam_notes(&odd, &odd.beams[2], 0),
            ["Virtual SADs 2000 / 1800 mm: source at their mean"]
        );
        odd.beams[2].ion_beam = None;
        assert_eq!(
            beam_notes(&odd, &odd.beams[2], 0),
            ["Virtual SADs missing: no beam's eye view"]
        );
        set_lang(Lang::Fr);
    }

    /// The seed's plan whose « AP » is an electron beam of 9 MeV: applicator « A10 » of 100 mm
    /// mounted 950 mm from the source, an insert (APERTURE block) of 60 mm in 32 points; its
    /// jaws and MLC kept (never its field).
    pub(crate) fn electron_plan() -> RtPlan {
        use oxideviewer_core::rtplan::{Accessories, Applicator, ApplicatorType, Block};
        let mut plan = seed_plan();
        let ap = &mut plan.beams[0];
        ap.radiation = "ELECTRON".into();
        ap.energy = Some(9.0);
        ap.blocks = 1;
        ap.accessories = Accessories {
            applicator: Some(Applicator {
                id: "A10".into(),
                kind: ApplicatorType::ElectronSquare,
                description: String::new(),
                shape: Some(ApplicatorShape::Square(100.0)),
                mounting_distance: Some(950.0),
            }),
            applicator_items: 1,
            blocks: vec![Block {
                number: Some(1),
                name: "Insert".into(),
                kind: BlockType::Aperture,
                divergence: Some(true),
                tray_distance: Some(950.0),
                outline: (0..32)
                    .map(|k| {
                        let t = std::f64::consts::TAU * f64::from(k) / 32.0;
                        [30.0 * t.cos(), 30.0 * t.sin()]
                    })
                    .collect(),
            }],
        };
        plan
    }

    /// The seed's plan whose « AP » (jaws and an MLC open on a disc of 35 mm) carries a
    /// stereotactic cone of 20 mm (`shape`: `None` for an opening that cannot be read).
    pub(crate) fn cone_plan(shape: Option<ApplicatorShape>) -> RtPlan {
        use oxideviewer_core::rtplan::{Accessories, Applicator, ApplicatorType};
        let mut plan = seed_plan();
        plan.beams[0].accessories = Accessories {
            applicator: Some(Applicator {
                id: "C20".into(),
                kind: ApplicatorType::Stereotactic,
                description: String::new(),
                shape,
                mounting_distance: None,
            }),
            applicator_items: 1,
            blocks: Vec::new(),
        };
        plan
    }

    #[test]
    fn photon_cones_cut_the_field_and_say_it() {
        set_lang(Lang::Fr);
        let plan = cone_plan(Some(ApplicatorShape::Circle(20.0)));
        let ap = &plan.beams[0];
        // A 64-gon of radius 10: 3.1 cm², never the MLC's 40.7 cm².
        assert_eq!(
            beam_field_text(&field(ap, 0)),
            "X -40 → 40 · Y -40 → 32.5 mm · MLCX 14 / 40 paires ouvertes ∩ applicateur · 3.1 cm²"
        );
        assert_eq!(
            beam_notes(&plan, ap, 0),
            [
                "Ouverture de l'applicateur dessinée à l'isocentre",
                "Applicateur circulaire dessiné en polygone de 64 côtés (aire à 0,2 % près)"
            ]
        );
        assert_eq!(
            applicator_text(ap).as_deref(),
            Some("Applicateur C20 (⌀ 20 mm)")
        );
        // In 3D and in its beam's-eye view: the cut field, the applicator's opening.
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        let f = beams[0].fields[0].2.as_ref().unwrap();
        assert!(
            (f.aperture().area_mm2 - 313.655).abs() < 1e-3,
            "{}",
            f.aperture().area_mm2
        );
        let view = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let target =
            bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        let shown = target.field.as_ref().unwrap();
        assert_eq!(shown.applicator().map(<[_]>::len), Some(CIRCLE_SIDES));
        assert!(shown.aperture().jaws);
        // An opening that cannot be read: no field, said.
        let plan = cone_plan(None);
        assert_eq!(
            beam_notes(&plan, &plan.beams[0], 0),
            ["Applicateur illisible : champ non dessiné"]
        );
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        assert_eq!(beams[0].fields[0].2, Err(FieldRefusal::Applicator));
        set_lang(Lang::En);
        assert_eq!(
            beam_notes(&plan, &plan.beams[0], 0),
            ["Applicator unreadable: field not drawn"]
        );
        let plan = cone_plan(Some(ApplicatorShape::Square(10.0)));
        assert_eq!(
            beam_field_text(&field(&plan.beams[0], 0)),
            "X -40 → 40 · Y -40 → 32.5 mm · MLCX 14 / 40 pairs open ∩ applicator · 1.0 cm²"
        );
        assert_eq!(
            beam_notes(&plan, &plan.beams[0], 0),
            ["Applicator opening drawn at the isocentre"]
        );
        set_lang(Lang::De);
        let unreadable = cone_plan(None);
        assert_eq!(
            beam_notes(&unreadable, &unreadable.beams[0], 0),
            ["Applikator unlesbar: Feld nicht gezeichnet"]
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn field_text_of_an_electron_beam() {
        set_lang(Lang::Fr);
        let plan = electron_plan();
        let ap = &plan.beams[0];
        assert_eq!(radiation_text(ap), "ELECTRON 9 MeV");
        assert_eq!(
            beam_field_text(&field(ap, 0)),
            "applicateur ∩ insert · 28.1 cm²"
        );
        assert_eq!(
            applicator_text(ap).as_deref(),
            Some("Applicateur A10 (100 mm), insert")
        );
        // Its blocks are its insert: not counted again, not listed as photon blocks.
        assert_eq!(accessories_text(ap), "");
        assert_eq!(blocks_text(ap), None);
        // The applicator alone, a rectangle, a circle, a shielding, no readable opening.
        let mut b = ap.clone();
        b.accessories.blocks.clear();
        assert_eq!(beam_field_text(&field(&b, 0)), "applicateur · 100.0 cm²");
        assert_eq!(
            applicator_text(&b).as_deref(),
            Some("Applicateur A10 (100 mm)")
        );
        fn applicator(b: &mut Beam) -> &mut Option<ApplicatorShape> {
            &mut b.accessories.applicator.as_mut().unwrap().shape
        }
        *applicator(&mut b) = Some(ApplicatorShape::Rectangle(100.0, 62.5));
        assert_eq!(
            applicator_text(&b).as_deref(),
            Some("Applicateur A10 (100 × 62.5 mm)")
        );
        *applicator(&mut b) = Some(ApplicatorShape::Circle(60.0));
        assert_eq!(
            applicator_text(&b).as_deref(),
            Some("Applicateur A10 (⌀ 60 mm)")
        );
        let mut shielded = ap.clone();
        shielded.accessories.blocks[0].kind = BlockType::Shielding;
        assert_eq!(
            beam_field_text(&field(&shielded, 0)),
            "applicateur − protection · 71.9 cm²"
        );
        assert_eq!(
            applicator_text(&shielded).as_deref(),
            Some("Applicateur A10 (100 mm), protection")
        );
        b.accessories.applicator.as_mut().unwrap().shape = None;
        assert_eq!(
            applicator_text(&b).as_deref(),
            Some("Applicateur A10 (ouverture illisible)")
        );
        assert_eq!(
            beam_field_text(&field(&b, 0)),
            "Applicateur absent ou illisible : champ non dessiné"
        );
        let mut unread = ap.clone();
        unread.accessories.blocks[0].outline.clear();
        assert_eq!(
            beam_field_text(&field(&unread, 0)),
            "Bloc 1 illisible : champ non dessiné"
        );
        assert_eq!(applicator_text(&seed_plan().beams[0]), None);
        // Photon blocks: listed, not drawn, no longer counted.
        let mut photon = seed_plan();
        photon.beams[0].blocks = 2;
        photon.beams[0].accessories.blocks = vec![
            ap.accessories.blocks[0].clone(),
            oxideviewer_core::rtplan::Block {
                kind: BlockType::Shielding,
                outline: Vec::new(),
                ..ap.accessories.blocks[0].clone()
            },
        ];
        assert_eq!(
            blocks_text(&photon.beams[0]).as_deref(),
            Some("Bloc APERTURE, 32 points, Bloc SHIELDING, points illisibles")
        );
        assert_eq!(accessories_text(&photon.beams[0]), "");
        assert_eq!(
            beam_notes(&photon, &photon.beams[0], 0),
            ["Blocs lus, non dessinés"]
        );
        assert_eq!(
            beam_field_text(&field(&photon.beams[0], 0)),
            field_text(&aperture(&seed_plan().beams[0], 0))
        );
        // No radiation type: said, never taken for photons.
        let mut none = seed_plan();
        none.beams[0].radiation.clear();
        assert_eq!(
            beam_notes(&none, &none.beams[0], 0),
            ["Type de rayonnement absent : champ non dessiné"]
        );
        set_lang(Lang::En);
        assert_eq!(
            beam_field_text(&field(ap, 0)),
            "applicator ∩ insert · 28.1 cm²"
        );
        assert_eq!(
            applicator_text(ap).as_deref(),
            Some("Applicator A10 (100 mm), insert")
        );
        assert_eq!(
            beam_field_text(&field(&b, 0)),
            "Applicator missing or unreadable: field not drawn"
        );
        assert_eq!(
            blocks_text(&photon.beams[0]).as_deref(),
            Some("Block APERTURE, 32 points, Block SHIELDING, points unreadable")
        );
        assert_eq!(
            beam_notes(&none, &none.beams[0], 0),
            ["Radiation type missing: field not drawn"]
        );
        set_lang(Lang::De);
        assert_eq!(
            beam_field_text(&field(ap, 0)),
            "Applikator ∩ Einsatz · 28.1 cm²"
        );
        assert_eq!(
            applicator_text(ap).as_deref(),
            Some("Applikator A10 (100 mm), Einsatz")
        );
        assert_eq!(
            beam_notes(&none, &none.beams[0], 0),
            ["Strahlungsart fehlt: Feld nicht gezeichnet"]
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn beam_notes_no_longer_say_applicator_unread() {
        set_lang(Lang::Fr);
        let plan = electron_plan();
        // What is approximate in the drawing, never « applicateur non lu ».
        assert_eq!(
            beam_notes(&plan, &plan.beams[0], 0),
            [
                "Ouverture de l'applicateur dessinée à l'isocentre",
                "Divergence d'électrons approchée"
            ]
        );
        let mut circle = plan.clone();
        circle.beams[0]
            .accessories
            .applicator
            .as_mut()
            .unwrap()
            .shape = Some(ApplicatorShape::Circle(60.0));
        circle.beams[0].source_axis_distance = None;
        assert_eq!(
            beam_notes(&circle, &circle.beams[0], 0),
            [
                "DSA absente : 1000 mm supposés",
                "Ouverture de l'applicateur dessinée à l'isocentre",
                "Divergence d'électrons approchée",
                "Applicateur circulaire dessiné en polygone de 64 côtés (aire à 0,2 % près)"
            ]
        );
        set_lang(Lang::En);
        assert_eq!(
            beam_notes(&circle, &circle.beams[0], 0)[1..],
            [
                "Applicator opening drawn at the isocentre",
                "Approximate electron divergence",
                "Circular applicator drawn as a polygon of 64 sides (area within 0.2 %)"
            ]
        );
        set_lang(Lang::De);
        assert_eq!(
            beam_notes(&plan, &plan.beams[0], 0),
            [
                "Applikatoröffnung im Isozentrum gezeichnet",
                "Elektronendivergenz angenähert"
            ]
        );
        set_lang(Lang::Fr);
        // In 3D: its electron field, at its point.
        let beams = scene_3d(&[input(&plan, &[])], Some(FRAME), None, 0);
        let field = beams[0].fields[0].2.as_ref().unwrap();
        let e = field.electron().unwrap();
        assert!(
            (field.aperture().area_mm2 - 2809.3).abs() < 0.1,
            "{}",
            field.aperture().area_mm2
        );
        assert_eq!(e.applicator.len(), 4);
        // Its beam's-eye view sized on the applicator, holding the electron field.
        let view = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let target =
            bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        assert!(target.field.as_ref().unwrap().electron().is_some());
    }

    /// A plan of two scanned proton beams as the seed's « Plan protons » (`tools/seed`
    /// `proton_beams`), read back from its RT Ion Plan file: HFS, isocentre (0, 0, 64), gantries
    /// 90° and 270°, virtual SADs 2000 / 1800 mm, 120 and 80 MU, a snout and a range shifter;
    /// layers of 150, 140 and 130 MeV, each the 49 spots of the 5 mm grid within 20 mm of the
    /// isocentre, of weight `f × (1 + ⌊r / 5⌋ / 4)`, `f` = 1, 0.75, 0.5.
    pub(crate) fn ion_plan() -> RtPlan {
        use oxideviewer_core::rtplan::{EnergyLayer, RangeShifter, Snout, Spot, encode_ion_plan};
        let spots = |factor: f64| -> Vec<Spot> {
            let mut spots = Vec::new();
            for j in -4i32..=4 {
                for i in -4i32..=4 {
                    let (x, y) = (5.0 * f64::from(i), 5.0 * f64::from(j));
                    let r = x.hypot(y);
                    if r <= 20.0 {
                        spots.push(Spot {
                            x,
                            y,
                            weight: factor * (1.0 + (r / 5.0).floor() / 4.0),
                            meterset: None,
                        });
                    }
                }
            }
            spots
        };
        let beam = |number: i32, gantry: f64| Beam {
            number: Some(number),
            name: format!("Protons {gantry:.0}"),
            kind: "STATIC".into(),
            radiation: "PROTON".into(),
            ion: true,
            delivery: "TREATMENT".into(),
            patient_setup: Some(1),
            gantry_start: Some(gantry),
            gantry_stop: Some(gantry),
            gantry_direction: "NONE".into(),
            collimator: Some(0.0),
            couch: Some(0.0),
            isocenter: Some(Vec3::new(0.0, 0.0, 64.0)),
            ion_beam: Some(IonBeam {
                particle: Particle::Proton,
                scan_mode: ScanMode::Modulated,
                virtual_sad: Some([2000.0, 1800.0]),
                snouts: vec![Snout {
                    id: "SNOUT-M".into(),
                    accessory_code: "SN-M".into(),
                }],
                range_shifters: vec![RangeShifter {
                    number: Some(1),
                    id: "RS40".into(),
                    kind: "BINARY".into(),
                    material: "PMMA".into(),
                    description: String::new(),
                }],
                layers: [(150.0, 1.0), (140.0, 0.75), (130.0, 0.5)]
                    .into_iter()
                    .map(|(energy, factor)| {
                        let spots = spots(factor);
                        EnergyLayer {
                            energy_mev: Some(energy),
                            spot_count: spots.len(),
                            spots,
                            ..EnergyLayer::default()
                        }
                    })
                    .collect(),
                ..IonBeam::default()
            }),
            ..Beam::default()
        };
        let plan = RtPlan {
            sop_uid: SOP.into(),
            label: "Plan protons".into(),
            class: PlanClass::RtIonPlan,
            fraction_groups: vec![FractionGroup {
                number: Some(1),
                fractions_planned: Some(30),
                beams: [(1, 120.0), (2, 80.0)]
                    .into_iter()
                    .map(|(number, mu)| ReferencedBeam {
                        number: Some(number),
                        meterset: Some(mu),
                        dose: None,
                    })
                    .collect(),
                ..FractionGroup::default()
            }],
            patient_setups: vec![PatientSetup {
                number: Some(1),
                position: "HFS".into(),
            }],
            beams: vec![beam(1, 90.0), beam(2, 270.0)],
            ..RtPlan::default()
        };
        let ctx = RtPlanContext {
            frame_of_reference_uid: FRAME.into(),
            ..RtPlanContext::default()
        };
        decode_rtplan(&encode_ion_plan(&plan, &ctx).unwrap()).unwrap()
    }

    #[test]
    fn ion_beam_text() {
        set_lang(Lang::Fr);
        let plan = ion_plan();
        let b = &plan.beams[0];
        assert!(b.issues.is_empty(), "{:?}", b.issues);
        assert_eq!(radiation_text(b), "PROTON 130–150 MeV");
        assert_eq!(beam_meterset_text(&plan, b), "120 MU");
        assert_eq!(
            ion_text(&plan, b).as_deref(),
            Some(
                "3 couches · 147 spots · mètres-set 120 MU · balayage MODULATED · snout SNOUT-M · range shifter RS40 · DSA virtuelles 2000 / 1800 mm · DSA moyenne 1900 mm"
            )
        );
        assert_eq!(
            layer_text(b, 1).as_deref(),
            Some("couche 2 / 3 · 140 MeV · 49 spots · 40 MU · PC 3–4 / 6")
        );
        // Past the last layer: the last.
        assert!(
            layer_text(b, 7)
                .unwrap()
                .starts_with("couche 3 / 3 · 130 MeV")
        );
        // Drawn, nothing assumed but the mean of the virtual SADs.
        assert_eq!(
            beam_notes(&plan, b, 0),
            ["DSA virtuelles 2000 / 1800 mm : source à leur moyenne"]
        );
        // A photon beam has no ion line.
        assert_eq!(ion_text(&seed_plan(), &seed_plan().beams[0]), None);
        assert_eq!(layer_text(&seed_plan().beams[0], 0), None);
        // Another ion, equal virtual SADs, particles counted, no unit, passive.
        let mut carbon = plan.clone();
        let c = &mut carbon.beams[0];
        let ion = c.ion_beam.as_mut().unwrap();
        ion.particle = Particle::Ion {
            atomic_number: Some(6),
            mass_number: Some(12),
            charge_state: None,
        };
        ion.virtual_sad = Some([2000.0, 2000.0]);
        ion.dosimeter_unit = DosimeterUnit::Np;
        ion.meterset = Some(2.5e10);
        ion.snouts.clear();
        ion.range_shifters.clear();
        ion.scan_mode = ScanMode::Uniform;
        assert_eq!(radiation_text(c), "ION (Z 6, A 12) 130–150 MeV/u");
        assert_eq!(beam_meterset_text(&carbon, &carbon.beams[0]), "2.500e10 NP");
        assert_eq!(
            ion_text(&carbon, &carbon.beams[0]).as_deref(),
            Some(
                "3 couches · mètres-set 2.500e10 NP · balayage UNIFORM · DSA virtuelles 2000 / 2000 mm"
            )
        );
        assert_eq!(
            beam_notes(&carbon, &carbon.beams[0], 0),
            ["Balayage UNIFORM : pas de spots à dessiner"]
        );
        assert_eq!(
            meterset_text(12.0, &DosimeterUnit::Other(String::new())),
            "12 (sans unité)"
        );
        assert_eq!(
            meterset_text(12.0, &DosimeterUnit::Other("GY".into())),
            "12 (unité GY inconnue)"
        );
        // What the file did not let read is said.
        let mut odd = plan.clone();
        odd.beams[0].issues = vec![
            BeamIssue::LayersOutOfPairs,
            BeamIssue::Spots { point: 2 },
            BeamIssue::TooManySpots,
        ];
        odd.beams[0].ion_beam.as_mut().unwrap().virtual_sad = None;
        assert_eq!(
            beam_notes(&odd, &odd.beams[0], 0),
            [
                "DSA virtuelles absentes : pas de vue du faisceau",
                "Couches hors des paires de points de contrôle : lues point par point",
                "Spots illisibles au point de contrôle 3 : couche sans spots",
                "Spots au-delà du budget de lecture : couches lues sans leurs spots"
            ]
        );
        assert!(
            ion_text(&odd, &odd.beams[0])
                .unwrap()
                .ends_with("range shifter RS40 · DSA virtuelles absentes")
        );
        set_lang(Lang::En);
        assert_eq!(
            ion_text(&plan, b).as_deref(),
            Some(
                "3 layers · 147 spots · meterset 120 MU · scan MODULATED · snout SNOUT-M · range shifter RS40 · Virtual SADs 2000 / 1800 mm · Mean SAD 1900 mm"
            )
        );
        assert_eq!(
            layer_text(b, 0).as_deref(),
            Some("layer 1 / 3 · 150 MeV · 49 spots · 53.3 MU · CP 1–2 / 6")
        );
        set_lang(Lang::De);
        assert_eq!(
            ion_text(&plan, b).as_deref(),
            Some(
                "3 Schichten · 147 Spots · Meterset 120 MU · Scan MODULATED · Snout SNOUT-M · Range Shifter RS40 · Virtuelle SAD 2000 / 1800 mm · Mittlere SAD 1900 mm"
            )
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn ion_bev_steps_layers() {
        set_lang(Lang::Fr);
        let plan = ion_plan();
        let envelopes = envelopes(&plan);
        let plans = [PlanInput {
            envelopes: &envelopes,
            ..input(&plan, &[])
        }];
        let view = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let at =
            |step: usize| bev_target(&plans, Some(FRAME), Modality3d::Ct, &view, step).unwrap();
        // Its steps are its layers: ← / → go from one to the next, bounded.
        let first = at(0);
        let ion = first.ion.as_ref().unwrap();
        assert_eq!((ion.layer, ion.layers), (0, 3));
        assert_eq!(first.steps(), (0, 3));
        assert_eq!((first.point, first.points), (0, 6));
        assert_eq!(first.stepped(1), Some(1));
        assert_eq!(first.stepped(-1), None);
        assert_eq!(at(2).stepped(1), None);
        assert_eq!(at(9).steps(), (2, 3));
        // Layer 2: its first control point, its energy, its 49 spots as circles.
        let second = at(1);
        assert_eq!(second.point, 2);
        let ion = second.ion.as_ref().unwrap();
        assert_eq!(
            (ion.energy_mev, ion.energy_unit, ion.spot_count),
            (Some(140.0), "MeV", 49)
        );
        let SpotDrawing::Circles(marks) = &ion.spots else {
            panic!("{:?}", ion.spots)
        };
        assert_eq!(marks.len(), 49);
        // Weights as written; radius √(w / the beam's largest, 1.5 at 150 MeV).
        let edge = marks.iter().find(|m| (m.x, m.y) == (20.0, 0.0)).unwrap();
        assert_eq!(edge.weight, 0.75 * 2.0);
        assert!((edge.radius - (1.5f64 / 2.0).sqrt()).abs() < 1e-12);
        let centre = marks.iter().find(|m| (m.x, m.y) == (0.0, 0.0)).unwrap();
        assert!((centre.radius - (0.75f64 / 2.0).sqrt()).abs() < 1e-12);
        // Colours by relative energy: blue, green, red.
        assert_eq!(at(2).ion.unwrap().color, Colormap::Rainbow.rgb(0.0));
        assert_eq!(ion.color, Colormap::Rainbow.rgb(0.5));
        assert_eq!(
            first.ion.as_ref().unwrap().color,
            Colormap::Rainbow.rgb(1.0)
        );
        // From the mean of the virtual SADs, along +x for a gantry at 90° (HFS).
        assert_near(second.frame.source, Vec3::new(1900.0, 0.0, 64.0), 1e-6);
        assert_eq!(
            second.frame.ion_source,
            Some(IonSource::Mean([2000.0, 1800.0]))
        );
        // The envelope reaches 20 mm: the smallest view.
        assert!((second.half_mm - 100.0).abs() < 1e-9);
        assert!(second.field.is_none());
        assert_eq!(
            bev_banner(&second),
            "Vue du faisceau · Protons 90 · Plan protons — bras 90°, coll. 0°, table 0° · couche 2 / 3 · 140 MeV · 49 spots · DSA moyenne 1900 mm"
        );
        assert_eq!(
            bev_help(&second),
            "← → couches · ↑ ↓ faisceaux · Échap pour quitter"
        );
        // Equal virtual SADs: « DSA virtuelle ».
        let mut equal = plan.clone();
        equal.beams[0].ion_beam.as_mut().unwrap().virtual_sad = Some([2000.0, 2000.0]);
        let target =
            bev_target(&[input(&equal, &[])], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        assert!(bev_banner(&target).ends_with("· 49 spots · DSA virtuelle 2000 mm"));
        // ↑ / ↓ still the beams.
        assert_eq!(
            bev_step_beam(&plans, Some(FRAME), &view, 1),
            Some(BevView {
                plan: SOP.into(),
                beam: Some(2)
            })
        );
        // The 3D of the chosen beam at layer 3: its points 5–6, the envelope of all its spots.
        let chosen = (SOP.to_owned(), Some(1));
        let beams = scene_3d(&plans, Some(FRAME), Some(&chosen), 2);
        assert_eq!((beams[0].point, beams[0].layer), (4, Some(2)));
        assert_eq!((beams[1].point, beams[1].layer), (0, Some(0)));
        let hull = &beams[0].envelope;
        assert_eq!(hull, &envelopes[0]);
        assert!(hull.len() >= 8 && hull.iter().all(|[x, y]| x.hypot(*y) <= 20.0 + 1e-9));
        assert!(hull.contains(&[20.0, 0.0]) && hull.contains(&[0.0, -20.0]));
        // Computed when the input has none (the same).
        assert_eq!(
            &scene_3d(&[input(&plan, &[])], Some(FRAME), Some(&chosen), 2)[0].envelope,
            hull
        );
        // The panel's steps: the layers; a photon beam's: its control points.
        assert_eq!(step_count(&plan.beams[0]), 3);
        assert_eq!(step_point(&plan.beams[0], 1), 2);
        assert_eq!(step_count(&seed_plan().beams[2]), 37);
        assert_eq!(step_point(&seed_plan().beams[2], 40), 36);
        // A photon beam's banner and keys are unchanged.
        let ap = bev_target(
            &[input(&seed_plan(), &[])],
            Some(FRAME),
            Modality3d::Ct,
            &BevView {
                plan: SOP.into(),
                beam: Some(1),
            },
            0,
        )
        .unwrap();
        assert_eq!(ap.ion, None);
        assert_eq!(
            bev_help(&ap),
            "← → points de contrôle · ↑ ↓ faisceaux · Échap pour quitter"
        );
        set_lang(Lang::En);
        assert_eq!(
            bev_banner(&second),
            "Beam's eye view · Protons 90 · Plan protons — gantry 90°, coll. 0°, couch 0° · layer 2 / 3 · 140 MeV · 49 spots · Mean SAD 1900 mm"
        );
        assert_eq!(bev_help(&second), "← → layers · ↑ ↓ beams · Esc to leave");
        set_lang(Lang::De);
        assert_eq!(
            bev_help(&second),
            "← → Schichten · ↑ ↓ Strahlen · Esc zum Verlassen"
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn dense_layers_use_the_density_grid() {
        use oxideviewer_core::rtplan::Spot;
        set_lang(Lang::Fr);
        let spot = |x: f64, y: f64, weight: f64| Spot {
            x,
            y,
            weight,
            meterset: None,
        };
        // 2 000 spots: circles; one more: the density grid, said in the banner.
        let mut plan = ion_plan();
        let line = |n: usize| -> Vec<Spot> {
            (0..n)
                .map(|k| spot(-20.0 + 0.02 * k as f64, 0.5, 1.0))
                .collect()
        };
        let layer = &mut plan.beams[0].ion_beam.as_mut().unwrap().layers[0];
        layer.spots = line(MAX_SPOT_CIRCLES);
        layer.spot_count = MAX_SPOT_CIRCLES;
        let view = BevView {
            plan: SOP.into(),
            beam: Some(1),
        };
        let target =
            bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        assert!(matches!(&target.ion.unwrap().spots, SpotDrawing::Circles(c) if c.len() == 2000));
        let layer = &mut plan.beams[0].ion_beam.as_mut().unwrap().layers[0];
        layer.spots = line(MAX_SPOT_CIRCLES + 1);
        layer.spot_count = MAX_SPOT_CIRCLES + 1;
        let target =
            bev_target(&[input(&plan, &[])], Some(FRAME), Modality3d::Ct, &view, 0).unwrap();
        let SpotDrawing::Density(grid) = &target.ion.as_ref().unwrap().spots else {
            panic!("circles beyond {MAX_SPOT_CIRCLES}")
        };
        // 40 mm in cells of 2 mm, 100 spots of weight 1 in each but the last (one spot): the
        // full cells at the last level, the lone spot at the first.
        assert_eq!(grid.cell_mm, DENSITY_CELL_MM);
        assert_eq!(grid.cells, 21);
        assert_eq!(grid.levels.len(), DENSITY_LEVELS);
        assert_eq!(grid.levels[DENSITY_LEVELS - 1].len(), 20);
        assert_eq!(grid.levels[0], [[10, 0]]);
        assert!(
            bev_banner(&target).contains(
                "· couche 1 / 3 · 150 MeV · 2001 spots, densité sur une grille de 2 mm ·"
            )
        );
        // Weights summed by cell, by level of the largest sum; a weight that is not a number
        // left out.
        let grid = density_grid(&[
            spot(0.5, 0.5, 1.0),
            spot(1.5, 1.9, 3.0),
            spot(2.5, 0.0, 1.0),
            spot(-0.5, 0.0, 0.0),
            spot(9.0, 9.0, f64::NAN),
        ]);
        assert_eq!(grid.cells, 3);
        assert_eq!(grid.levels[DENSITY_LEVELS - 1], [[0, 0]]);
        assert_eq!(grid.levels[1], [[1, 0]]);
        assert_eq!(grid.levels[0], [[-1, 0]]);
        assert_eq!(grid.left_out, 1);
        // Too many cells over the box of the spots: larger ones, 2 mm times the smallest power
        // of two that fits (400 × 400 mm: 200² cells of 2 mm, 100² of 4 mm).
        let wide: Vec<Spot> = (0..200)
            .flat_map(|i| (0..200).map(move |j| (i, j)))
            .map(|(i, j)| spot(2.0 * i as f64, 2.0 * j as f64, 1.0))
            .collect();
        let grid = density_grid(&wide);
        assert_eq!(grid.cell_mm, 4.0);
        assert_eq!((grid.cells, grid.left_out), (10_000, 0));
        // A line of 20 000 spots 2 mm apart reaching 40 m: only those within 1 m of the axis.
        let far: Vec<Spot> = (0..20_000)
            .map(|k| spot(2.0 * k as f64, 0.0, 1.0))
            .collect();
        let grid = density_grid(&far);
        assert_eq!(
            (grid.cell_mm, grid.cells, grid.left_out),
            (2.0, 501, 19_499)
        );
        let mut dense = target.clone();
        if let Some(SpotDrawing::Density(g)) = dense.ion.as_mut().map(|i| &mut i.spots) {
            g.left_out = 3;
        }
        assert!(bev_banner(&dense).contains(
            "2001 spots, densité sur une grille de 2 mm, 3 hors de la grille (illisibles ou à plus de 1000 mm de l'axe) ·"
        ));
        set_lang(Lang::En);
        assert!(bev_banner(&target).contains("2001 spots, density on a 2 mm grid"));
        assert!(bev_banner(&dense).contains(
            "2001 spots, density on a 2 mm grid, 3 off the grid (unreadable or more than 1000 mm from the axis)"
        ));
        set_lang(Lang::De);
        assert!(bev_banner(&dense).contains(
            "2001 Spots, Dichte auf einem 2-mm-Raster, 3 außerhalb des Rasters (unlesbar oder mehr als 1000 mm von der Achse)"
        ));
        set_lang(Lang::Fr);
    }

    #[test]
    fn spread_spots_make_their_grid_in_one_pass() {
        use oxideviewer_core::rtplan::Spot;
        // Spots spread geometrically up to 1.6e38 mm (FL reaches 3.4e38): the cell size comes
        // from their extent at once, never doubled pass after pass over all of them.
        let n = 1usize << 18;
        let spots: Vec<Spot> = (0..n)
            .map(|k| Spot {
                x: (88.0 * k as f64 / n as f64).exp(),
                y: 0.0,
                weight: 1.0,
                meterset: None,
            })
            .collect();
        let start = std::time::Instant::now();
        let grid = density_grid(&spots);
        let elapsed = start.elapsed();
        assert!(elapsed.as_secs_f64() < 2.0, "{elapsed:?}");
        assert!(grid.cells <= MAX_DENSITY_CELLS);
        // Kept: the spots within 1 m of the axis (x ≤ 1000 ⇔ k ≤ N ln 1000 / 88), the others
        // left out and counted.
        let kept = spots.iter().filter(|s| s.x <= MAX_SPOT_MM).count();
        assert_eq!(kept, (n as f64 * 1000f64.ln() / 88.0).floor() as usize + 1);
        assert_eq!(grid.left_out, n - kept);
        assert_eq!(grid.cell_mm, DENSITY_CELL_MM);
        let summed: usize = grid.levels.iter().map(Vec::len).sum();
        assert_eq!(summed, grid.cells);
    }

    #[test]
    fn ion_and_tilted_beams_have_their_2d_axis() {
        // The protons' axes in 2D, through the IEC chain (HFS: gantry 90° toward +x).
        let plan = ion_plan();
        let axes = &marks_of(&plan)[0].axes;
        assert_eq!(
            axes.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            ["Protons 90", "Protons 270"]
        );
        assert_near(axes[0].directions[0], Vec3::new(1.0, 0.0, 0.0), 1e-12);
        assert_near(axes[1].directions[0], Vec3::new(-1.0, 0.0, 0.0), 1e-12);
        // On a pitched and rolled table top: the full chain (`chain_reference.py`, case 3
        // without the collimator), as its 3D frame.
        let mut tilted = plan.clone();
        for p in &mut tilted.beams[0].points {
            p.couch = Some(20.0);
            p.table_pitch = Some(3.0);
            p.table_roll = Some(-2.0);
        }
        tilted.beams[0].couch = Some(20.0);
        let z = Vec3::new(0.939744884721, 0.014905752432, -0.341551416606);
        assert_near(marks_of(&tilted)[0].axes[0].directions[0], z, 1e-9);
        let beams = scene_3d(&[input(&tilted, &[])], Some(FRAME), None, 0);
        assert_near(beams[0].frame.axes.z, z, 1e-9);
    }
}
