//! Surfaces of a 3D cell (spec « vrt-rt-seg-dose » §5): which segments and closed RT
//! structures of its CT the cell shows (`segment_candidates`, `structure_candidates`,
//! `choose_shown`), how each one is drawn from its channel of the masks (`surface_objects`),
//! when the masks must be built again (`needs_rebuild`, from what they hold, `SurfaceBuilt`,
//! and what the tabs show, `SurfaceWanted`), which of their slices a stroke changes
//! (`dirty_mask_slices`) and what the cell says of masks below the CT's resolution
//! (`reduced_surfaces_text`). Pure, tested natively.
//!
//! Building and updating the masks (spec §4) follow these rules on the main thread, a slice at
//! a time: `SurfaceBuild` is the step machine of a build (boxes, plan, coverage, each step
//! bounded by its caller), `update_layer` recomputes the mask slices a stroke touched (copying
//! only those, `MaskVolume::slice_mut`), and `SurfaceStore`, the workspace's store, keeps the
//! masks of each CT shown in a visible 3D cell, builds them again after `REBUILD_DEBOUNCE_MS` of
//! calm when `needs_rebuild` says so, updates them without waiting once a stroke is over
//! (`SegmentationState::settled`) unless a build is running or due (it reads the strokes
//! itself), and publishes them to the cells (`SurfaceSceneState`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::rtstruct::{RoiStatus, StructureGeometry};
use oxideviewer_core::seg::{Labelmap, Segment, next_stamp};
use oxideviewer_core::vrt::mask::{
    IndexBox, MASK_BUDGET_TEXELS, MASK_CHANNELS, MASK_TEXTURES, MAX_SURFACES, MaskPlan, NativeGrid,
    RoiRaster, extend_layer_bounds, fraction_iso, parallel_to_slices, plan_masks, roi_bounds,
    seg_coverage_slice,
};
use oxideviewer_core::vrt::{BINARY_ISO, EXTERNAL_OPACITY_FACTOR, Hit, MaskVolume, SurfaceObject};

use crate::i18n::{tr, trf};
use crate::segmentation::{FractionDisplay, SegmentationState};
use crate::vrt::{VrtState, max_texture_size, mm};

/// One object a 3D cell may draw as a surface.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SurfaceKey {
    /// Segment `number` of the segmentation layer `layer` (`SegmentationState::id`).
    Segment { layer: u32, number: u8 },
    /// Structure `roi` (ROI Number) of the structure set of SOP Instance UID `set`.
    Structure { set: String, roi: i32 },
}

impl SurfaceKey {
    /// Its name in the cell's `data-vrt-*` attributes: `seg:<layer>:<number>`; `rt:<roi>`
    /// when at most one structure set is drawn on the CT, else `rt:<rank>:<roi>`, the rank of
    /// its set (from 1) in `sets`, the SOP Instance UIDs of the sets drawn on the CT in loading
    /// order (0 for a set not among them).
    pub fn attr(&self, sets: &[String]) -> String {
        match self {
            SurfaceKey::Segment { layer, number } => format!("seg:{layer}:{number}"),
            SurfaceKey::Structure { roi, .. } if sets.len() <= 1 => format!("rt:{roi}"),
            SurfaceKey::Structure { set, roi } => {
                let rank = sets.iter().position(|s| s == set).map_or(0, |i| i + 1);
                format!("rt:{rank}:{roi}")
            }
        }
    }

    /// The layer of a segment.
    pub fn layer(&self) -> Option<u32> {
        match self {
            SurfaceKey::Segment { layer, .. } => Some(*layer),
            SurfaceKey::Structure { .. } => None,
        }
    }
}

/// An object of the CT that the 3D cell may draw, as the tabs show it.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceCandidate {
    pub key: SurfaceKey,
    /// Name of the segment or structure.
    pub name: String,
    /// Name of its layer, or title of its structure set.
    pub source: String,
    pub rgb: [u8; 3],
    /// An `EXTERNAL` structure: a quarter of the opacity, never picked.
    pub external: bool,
    /// Shown by its tab (eye open, and its layer shown for a segment).
    pub visible: bool,
    /// A segment of the edited layer (`active_segmentation`, not read-only).
    pub edited: bool,
    /// Iso-level of a fractional layer's segment (`layer_iso`); `None`: `BINARY_ISO`. In a
    /// scene, that of what the masks hold (`SurfaceSceneState::candidates`).
    pub fractional_iso: Option<f32>,
    /// Contoured planes not parallel to the slices of the CT: not drawn in 3D (said).
    pub oblique_planes: usize,
}

/// Iso-level of the segments of a layer: `None` for a binary layer (`BINARY_ISO`), else the
/// threshold of its window (`fraction_iso` of `FractionDisplay::lowest_stored`: halfway
/// between the highest stored fraction the 2D hides and the lowest it shows).
pub fn layer_iso(fractional: bool, display: &FractionDisplay) -> Option<f32> {
    fractional.then(|| fraction_iso(display.lowest_stored()))
}

/// The candidates of a segmentation layer (`layer`: its id, `name`: its name): one per segment,
/// visible when the layer is `shown` and the segment's eye open, by increasing number.
pub fn segment_candidates(
    layer: u32,
    name: &str,
    segments: &[Segment],
    shown: bool,
    edited: bool,
    iso: Option<f32>,
) -> Vec<SurfaceCandidate> {
    let mut list: Vec<SurfaceCandidate> = segments
        .iter()
        .filter(|s| s.number != 0)
        .map(|s| SurfaceCandidate {
            key: SurfaceKey::Segment {
                layer,
                number: s.number,
            },
            name: s.label.clone(),
            source: name.to_owned(),
            rgb: s.color,
            external: false,
            visible: shown && s.visible,
            edited,
            fractional_iso: iso,
            oblique_planes: 0,
        })
        .collect();
    list.sort_by_key(|c| match c.key {
        SurfaceKey::Segment { number, .. } => number,
        SurfaceKey::Structure { .. } => 0,
    });
    list
}

/// The candidates of a structure set drawn on the CT (`sop`: its SOP Instance UID, `title`:
/// what the tab calls it), in the order of the file: the structures drawn in 2D
/// (`RoiStatus::Shown`, never `OtherFrame`, `NoContour` nor `Unsupported`) with at least one
/// closed contoured plane parallel to the slices of the CT (`native`; the others are counted
/// in `oblique_planes`). Points and open contours are marks, not surfaces.
pub fn structure_candidates(
    sop: &str,
    title: &str,
    geometry: &StructureGeometry,
    hidden: &BTreeSet<i32>,
    native: &NativeGrid,
) -> Vec<SurfaceCandidate> {
    let slices = native.axes[2];
    geometry
        .rois
        .iter()
        .filter(|roi| roi.status == RoiStatus::Shown)
        .filter_map(|roi| {
            let oblique = roi
                .planes
                .iter()
                .filter(|p| !parallel_to_slices(p.normal, slices))
                .count();
            (oblique < roi.planes.len()).then(|| SurfaceCandidate {
                key: SurfaceKey::Structure {
                    set: sop.to_owned(),
                    roi: roi.number,
                },
                name: roi.name.clone(),
                source: title.to_owned(),
                rgb: roi.color,
                external: roi.is_external(),
                visible: !hidden.contains(&roi.number),
                edited: false,
                fractional_iso: None,
                oblique_planes: oblique,
            })
        })
        .collect()
}

/// The candidates a 3D cell shows: indices into the candidates, and how many visible ones are
/// left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub shown: Vec<usize>,
    /// Visible candidates beyond `MAX_SURFACES` (said in the cell and the tab).
    pub dropped: usize,
}

/// The visible candidates shown, at most `MAX_SURFACES`: segments first (layers in their order
/// — bottom to top —, numbers increasing), then structures (sets in their order — loading —,
/// structures in their order — the file's), the `EXTERNAL` ones last: past 16, the body is the
/// first left out.
pub fn choose_shown(candidates: &[SurfaceCandidate]) -> Shown {
    // Layers and sets ranked by first appearance.
    let mut groups: Vec<GroupId<'_>> = Vec::new();
    let mut visible: Vec<(usize, (u8, usize, usize))> = Vec::new();
    for (i, c) in candidates.iter().enumerate() {
        let id = match &c.key {
            SurfaceKey::Segment { layer, .. } => GroupId::Layer(*layer),
            SurfaceKey::Structure { set, .. } => GroupId::Set(set.as_str()),
        };
        let group = match groups.iter().position(|g| *g == id) {
            Some(group) => group,
            None => {
                groups.push(id);
                groups.len() - 1
            }
        };
        if !c.visible {
            continue;
        }
        let order = match c.key {
            SurfaceKey::Segment { number, .. } => (0, group, usize::from(number)),
            SurfaceKey::Structure { .. } => (1 + u8::from(c.external), group, i),
        };
        visible.push((i, order));
    }
    visible.sort_by_key(|&(_, order)| order);
    let dropped = visible.len().saturating_sub(MAX_SURFACES);
    visible.truncate(MAX_SURFACES);
    Shown {
        shown: visible.into_iter().map(|(i, _)| i).collect(),
        dropped,
    }
}

/// The visible candidates a 3D cell does not draw, in the candidates' order: those beyond
/// `MAX_SURFACES` (not in `shown`, `choose_shown`) and those shown that found no channel in
/// the masks (`no_channel`: beside the edited layer's texture, the others share 12). Their
/// rows in the tabs say so (`not-in-3d`, `vrt-surface-dropped`); never a hidden one.
pub fn left_out(
    candidates: &[SurfaceCandidate],
    shown: &Shown,
    no_channel: &[SurfaceKey],
) -> Vec<SurfaceKey> {
    candidates
        .iter()
        .enumerate()
        .filter(|(i, c)| c.visible && (!shown.shown.contains(i) || no_channel.contains(&c.key)))
        .map(|(_, c)| c.key.clone())
        .collect()
}

/// A layer or a structure set, for `choose_shown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupId<'a> {
    Layer(u32),
    Set(&'a str),
}

/// The surfaces drawn from masks planned as `plan` for the objects `keys` (the boxes given to
/// `plan_masks`, its object indices), texture by texture, channel by channel (`Hit::Surface(o)`
/// is a rank in this list): each with the colour and iso-level of its candidate and the
/// opacity of `state` (`surface_opacity`, a quarter of it for `EXTERNAL`), 0 — exactly as if
/// absent — for a hidden candidate, one that is gone, or all of them when `surfaces_visible` is
/// off. Uniforms only: none of this rebuilds the masks.
pub fn surface_objects(
    candidates: &[SurfaceCandidate],
    keys: &[SurfaceKey],
    plan: &MaskPlan,
    state: &VrtState,
) -> Vec<SurfaceObject> {
    let opacity = if state.surface_opacity.is_finite() {
        state.surface_opacity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut objects = Vec::new();
    for (texture, planned) in plan.textures.iter().enumerate() {
        for (channel, &object) in planned.objects.iter().enumerate().take(MASK_CHANNELS) {
            let candidate = keys
                .get(object)
                .and_then(|key| candidates.iter().find(|c| &c.key == key));
            let Some(c) = candidate else {
                objects.push(SurfaceObject {
                    texture,
                    channel,
                    rgb: [0; 3],
                    alpha: 0.0,
                    iso: BINARY_ISO,
                    pickable: false,
                });
                continue;
            };
            let alpha = match (state.surfaces_visible && c.visible, c.external) {
                (false, _) => 0.0,
                (true, true) => opacity * EXTERNAL_OPACITY_FACTOR,
                (true, false) => opacity,
            };
            objects.push(SurfaceObject {
                texture,
                channel,
                rgb: c.rgb,
                alpha,
                iso: c.fractional_iso.unwrap_or(BINARY_ISO),
                pickable: !c.external,
            });
        }
    }
    objects
}

/// What each object of `surface_objects` draws, in its order (texture by texture, channel by
/// channel: `Hit::Surface(o)` indexes it): its key, `None` for a channel whose object is gone.
pub fn object_keys(keys: &[SurfaceKey], plan: &MaskPlan) -> Vec<Option<SurfaceKey>> {
    plan.textures
        .iter()
        .flat_map(|planned| planned.objects.iter().take(MASK_CHANNELS))
        .map(|&object| keys.get(object).cloned())
        .collect()
}

/// The names of the objects `keys` (the object indices of a plan) as `candidates` give them;
/// empty for an object that is none of theirs.
pub fn key_names(candidates: &[SurfaceCandidate], keys: &[SurfaceKey]) -> Vec<String> {
    keys.iter()
        .map(|key| {
            candidates
                .iter()
                .find(|c| &c.key == key)
                .map(|c| c.name.clone())
                .unwrap_or_default()
        })
        .collect()
}

/// The object a pick lies on: its key for `Hit::Surface(o)` (`objects` aligned on
/// `surface_objects`, `object_keys`), `None` for the CT, the overlay or a channel whose object
/// is gone.
pub fn hit_key(hit: Hit, objects: &[Option<SurfaceKey>]) -> Option<SurfaceKey> {
    match hit {
        Hit::Surface(o) => objects.get(o).cloned().flatten(),
        Hit::Ct | Hit::Overlay => None,
    }
}

/// `data-vrt-picked` of a pick: `ct`, `overlay`, or the key's `attr` (`sets` as for
/// `SurfaceKey::attr`); `surface` for a channel whose object is gone.
pub fn hit_attr(hit: Hit, key: Option<&SurfaceKey>, sets: &[String]) -> String {
    match (hit, key) {
        (Hit::Ct, _) => "ct".to_owned(),
        (Hit::Overlay, _) => "overlay".to_owned(),
        (Hit::Surface(_), Some(key)) => key.attr(sets),
        (Hit::Surface(_), None) => "surface".to_owned(),
    }
}

/// What the cell says of the visible objects it does not draw (`vrt-surfaces-dropped`; `None`
/// when it draws them all): those beyond `MAX_SURFACES` (`dropped`, `choose_shown`) and those
/// the masks found no channel for (`unplaced`: beside a texture of the edited layer, whose free
/// channels it keeps, the other objects share 12), never a silent removal.
pub fn dropped_text(dropped: usize, unplaced: usize) -> Option<String> {
    let n = dropped + unplaced;
    match (n, unplaced) {
        (0, _) => None,
        (1, 0) => Some(tr("1 objet non montré en 3D (16 au plus)").to_owned()),
        (1, _) => Some(
            tr("1 objet non montré en 3D (16 au plus, dont 4 pour la couche éditée)").to_owned(),
        ),
        (n, 0) => Some(trf(
            "{n} objets non montrés en 3D (16 au plus)",
            &[("n", n.to_string())],
        )),
        (n, _) => Some(trf(
            "{n} objets non montrés en 3D (16 au plus, dont 4 pour la couche éditée)",
            &[("n", n.to_string())],
        )),
    }
}

/// What the masks of a 3D cell hold: the input of `needs_rebuild`, written once a build ends
/// (`SurfaceBuilt::of_plan`) and kept up to date by the updates that follow strokes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SurfaceBuilt {
    /// The objects with a channel in the masks.
    pub keys: Vec<SurfaceKey>,
    /// The shown objects the build was given with nothing to draw (a segment not painted yet,
    /// a structure outside the CT): building again would change nothing; a segment painted
    /// since is the business of the update after its stroke.
    pub empty: Vec<SurfaceKey>,
    /// The shown objects the build was given that found no channel (`MaskPlan::dropped`: with
    /// a texture for the edited layer, the others share 12 channels).
    pub dropped: Vec<SurfaceKey>,
    /// The edited layer when the masks were planned.
    pub edited_layer: Option<u32>,
    /// Free channels of the edited layer's texture (0 without one): a segment of that layer
    /// shown since enters one by an update, without building again.
    pub edited_free: usize,
    /// `SegmentationState::map_generation` of each layer of the build.
    pub generations: BTreeMap<u32, u64>,
}

impl SurfaceBuilt {
    /// The summary of masks planned as `plan` for the objects `keys` (what the build was given:
    /// the shown objects), of boxes `boxes` (aligned on `keys`, within the CT: the input of
    /// `plan_masks`), `edited_layer` being the edited layer and `generations` the
    /// `map_generation` of the layers read.
    pub fn of_plan(
        keys: &[SurfaceKey],
        boxes: &[Option<IndexBox>],
        plan: &MaskPlan,
        edited_layer: Option<u32>,
        generations: BTreeMap<u32, u64>,
    ) -> SurfaceBuilt {
        let mut planned = vec![false; keys.len()];
        let mut built = SurfaceBuilt {
            edited_layer,
            generations,
            ..SurfaceBuilt::default()
        };
        for texture in &plan.textures {
            for &object in &texture.objects {
                let Some(key) = keys.get(object) else {
                    continue;
                };
                planned[object] = true;
                built.keys.push(key.clone());
            }
        }
        for (i, key) in keys.iter().enumerate() {
            if !planned[i] {
                match boxes.get(i) {
                    Some(Some(_)) => built.dropped.push(key.clone()),
                    _ => built.empty.push(key.clone()),
                }
            }
        }
        built.edited_free = plan
            .edited
            .and_then(|t| plan.textures.get(t))
            .map_or(0, |t| MASK_CHANNELS.saturating_sub(t.objects.len()));
        built
    }

    /// Whether the build was given `key` (it holds it, or found it empty or without channel).
    fn considered(&self, key: &SurfaceKey) -> bool {
        self.keys.contains(key) || self.empty.contains(key) || self.dropped.contains(key)
    }
}

/// What the tabs show to a 3D cell now: the other input of `needs_rebuild`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SurfaceWanted {
    /// The shown objects (`choose_shown`), in its order.
    pub shown: Vec<SurfaceKey>,
    /// Every candidate, shown or not: an object of the masks that is none any more (a
    /// structure set closed or replaced, a layer or a segment removed) frees its channel.
    pub candidates: Vec<SurfaceKey>,
    /// The edited layer of the CT's store (`active_segmentation`, not read-only).
    pub edited_layer: Option<u32>,
    /// `SegmentationState::map_generation` of each layer of the CT's store.
    pub generations: BTreeMap<u32, u64>,
}

impl SurfaceWanted {
    /// What `shown` of `candidates` asks for.
    pub fn of(
        candidates: &[SurfaceCandidate],
        shown: &Shown,
        edited_layer: Option<u32>,
        generations: BTreeMap<u32, u64>,
    ) -> SurfaceWanted {
        SurfaceWanted {
            shown: shown
                .shown
                .iter()
                .filter_map(|&i| candidates.get(i).map(|c| c.key.clone()))
                .collect(),
            candidates: candidates.iter().map(|c| c.key.clone()).collect(),
            edited_layer,
            generations,
        }
    }
}

/// The segments of the edited layer shown since the masks were built (never given to the
/// build): while they are no more than the free channels of the layer's texture, they enter
/// them by an update of the layer (their whole coverage, painted or not yet), without
/// building again.
pub fn entering_segments(built: &SurfaceBuilt, wanted: &SurfaceWanted) -> Vec<SurfaceKey> {
    wanted
        .shown
        .iter()
        .filter(|key| {
            built.edited_layer.is_some()
                && key.layer() == built.edited_layer
                && !built.considered(key)
        })
        .cloned()
        .collect()
}

/// Whether the masks `built` must be built again for what the tabs show, `wanted` (spec §4,
/// « Ce qui reconstruit »):
/// - another edited layer (its texture is the whole CT, the former one's grids are tight);
/// - a labelmap replaced whole (`map_generation` changed for a layer of the build);
/// - an object of the masks that is no candidate any more (removed: its channel is freed);
/// - a shown object the build was never given (an eye opened again on an object left out,
///   a structure set loaded or replaced, a layer added), except segments of the edited layer
///   while its texture has free channels for them all (`entering_segments`);
/// - a shown object that found no channel while an object of the masks is hidden since (its
///   channel would do; the edited layer's free channels are never given to other objects).
///
/// Never for an object hidden, shown again while in the masks, recoloured, or a window or
/// opacity changed (uniforms only); nor for a shown object the build found empty (a segment
/// painted afterwards is the update's business: `update_layer`, which also decides when a
/// stroke needs a build — a segment painted without a free channel or out of its tight grid
/// (`MaskGrid::room`), a fractional layer edited). Loop-free: masks just built for `wanted`
/// never need building again for it.
pub fn needs_rebuild(built: &SurfaceBuilt, wanted: &SurfaceWanted) -> bool {
    if built.edited_layer != wanted.edited_layer {
        return true;
    }
    let replaced = wanted
        .generations
        .iter()
        .any(|(layer, g)| built.generations.get(layer).is_some_and(|b| b != g));
    if replaced || built.keys.iter().any(|k| !wanted.candidates.contains(k)) {
        return true;
    }
    let entering = entering_segments(built, wanted);
    let new = wanted
        .shown
        .iter()
        .any(|key| !built.considered(key) && !entering.contains(key));
    if new || entering.len() > built.edited_free {
        return true;
    }
    let waiting = wanted.shown.iter().any(|key| built.dropped.contains(key));
    waiting && built.keys.iter().any(|k| !wanted.shown.contains(k))
}

/// The slices of the mask texture `texture` of `plan` to compute again after writes to the
/// native slices `native_slices` (`Labelmap::stamped_since`): each slice's whole block,
/// `k = (s − start) / f`, merged into increasing ranges; slices outside the grid ignored.
pub fn dirty_mask_slices(
    plan: &MaskPlan,
    texture: usize,
    native_slices: &[usize],
) -> Vec<Range<usize>> {
    let Some(grid) = plan.textures.get(texture).map(|t| &t.grid) else {
        return Vec::new();
    };
    let f = grid.factors[2].max(1) as usize;
    let mut slices: Vec<usize> = native_slices
        .iter()
        .filter_map(|&s| s.checked_sub(grid.start[2]).map(|d| d / f))
        .filter(|&k| k < grid.dims[2])
        .collect();
    slices.sort_unstable();
    slices.dedup();
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for k in slices {
        match ranges.last_mut() {
            Some(last) if last.end == k => last.end = k + 1,
            _ => ranges.push(k..k + 1),
        }
    }
    ranges
}

/// What the cell says of masks below the CT's resolution (`vrt-surfaces-reduced`; `None` when
/// every grid is native): « Surfaces réduites : Corps en voxels de 2.8 × 2.8 × 2.5 mm », the
/// objects of each reduced texture (`names`, aligned on the planned objects) and its voxels.
pub fn reduced_surfaces_text(plan: &MaskPlan, names: &[String]) -> Option<String> {
    let parts: Vec<String> = plan
        .textures
        .iter()
        .filter(|t| t.grid.factors != [1, 1, 1])
        .map(|t| {
            let objects: Vec<&str> = t
                .objects
                .iter()
                .filter_map(|&i| names.get(i).map(String::as_str))
                .collect();
            let [x, y, z] = t.grid.spacing;
            trf(
                "{names} en voxels de {x} × {y} × {z} mm",
                &[
                    ("names", objects.join(", ")),
                    ("x", mm(x)),
                    ("y", mm(y)),
                    ("z", mm(z)),
                ],
            )
        })
        .collect();
    let list = parts
        .into_iter()
        .reduce(|first, next| trf("{first} ; {next}", &[("first", first), ("next", next)]))?;
    Some(trf("Surfaces réduites : {list}", &[("list", list)]))
}

// ---------------------------------------------------------------------------
// Building and updating the masks (spec §4)
// ---------------------------------------------------------------------------

/// Main-thread time a build takes per animation frame, in ms (`Date::now`).
pub const BUILD_SLICE_MS: f64 = 8.0;
/// Calm before the masks are built again, in ms: eye clicks are grouped.
pub const REBUILD_DEBOUNCE_MS: u64 = 150;
/// Updates a scene keeps for the cells behind it (one further behind uploads every slice).
const MAX_CHANGES: usize = 256;

/// The labelmaps a build or an update reads, borrowed for the time of one call only: a
/// stroke between two steps of a build is caught by the update that follows its end.
pub trait LayerAccess {
    /// Runs `f` on the labelmap of the segmentation layer `id` and its fractions (`Some` for a
    /// fractional layer); not at all for an unknown layer.
    fn with_layer(&self, id: u32, f: &mut dyn FnMut(&Labelmap, Option<&Labelmap>));
}

impl LayerAccess for [SegmentationState] {
    fn with_layer(&self, id: u32, f: &mut dyn FnMut(&Labelmap, Option<&Labelmap>)) {
        if let Some(seg) = self.iter().find(|s| s.id() == id) {
            seg.with_labelmap(|map| seg.with_fractions(|fractions| f(map, fractions)));
        }
    }
}

impl LayerAccess for Vec<SegmentationState> {
    fn with_layer(&self, id: u32, f: &mut dyn FnMut(&Labelmap, Option<&Labelmap>)) {
        self.as_slice().with_layer(id, f);
    }
}

/// What a build reads for the shown objects.
#[derive(Debug, Clone)]
pub enum SurfaceSource {
    /// The shown segments `numbers` of the segmentation layer `layer`; `edited` for the edited
    /// layer, given even without a shown segment (its texture is planned once one is painted).
    Segments {
        layer: u32,
        numbers: Vec<u8>,
        edited: bool,
    },
    /// A shown closed structure, `key` naming its set and ROI number, `geometry` being its set's
    /// (shared, never copied: a body has hundreds of planes).
    Structure {
        key: SurfaceKey,
        geometry: Arc<StructureGeometry>,
    },
}

impl PartialEq for SurfaceSource {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                SurfaceSource::Segments {
                    layer,
                    numbers,
                    edited,
                },
                SurfaceSource::Segments {
                    layer: l,
                    numbers: n,
                    edited: e,
                },
            ) => (layer, numbers, edited) == (l, n, e),
            (
                SurfaceSource::Structure { key, geometry },
                SurfaceSource::Structure {
                    key: k,
                    geometry: g,
                },
            ) => key == k && Arc::ptr_eq(geometry, g),
            _ => false,
        }
    }
}

/// What a build of the shown candidates reads (`shown`, `choose_shown`'s): the shown segments
/// of each layer (layers in the order of `shown`, numbers in it), the edited layer `edited`
/// always (without a shown segment: none), then each shown structure, `geometry` giving the
/// geometry of a structure set by SOP Instance UID (the structures of an unknown set left out).
pub fn surface_sources(
    candidates: &[SurfaceCandidate],
    shown: &Shown,
    edited: Option<u32>,
    geometry: impl Fn(&str) -> Option<Arc<StructureGeometry>>,
) -> Vec<SurfaceSource> {
    let mut sources: Vec<SurfaceSource> = Vec::new();
    let mut structures = Vec::new();
    for c in shown.shown.iter().filter_map(|&i| candidates.get(i)) {
        match &c.key {
            SurfaceKey::Segment { layer, number } => {
                let numbers = sources.iter_mut().find_map(|s| match s {
                    SurfaceSource::Segments {
                        layer: l, numbers, ..
                    } if l == layer => Some(numbers),
                    _ => None,
                });
                match numbers {
                    Some(numbers) => numbers.push(*number),
                    None => sources.push(SurfaceSource::Segments {
                        layer: *layer,
                        numbers: vec![*number],
                        edited: edited == Some(*layer),
                    }),
                }
            }
            SurfaceKey::Structure { set, .. } => {
                if let Some(geometry) = geometry(set) {
                    structures.push(SurfaceSource::Structure {
                        key: c.key.clone(),
                        geometry,
                    });
                }
            }
        }
    }
    let given = |layer: u32| {
        sources
            .iter()
            .any(|s| matches!(s, SurfaceSource::Segments { layer: l, .. } if *l == layer))
    };
    if let Some(layer) = edited.filter(|&l| !given(l)) {
        sources.push(SurfaceSource::Segments {
            layer,
            numbers: Vec::new(),
            edited: true,
        });
    }
    sources.extend(structures);
    sources
}

/// The masks of a build, kept up to date by `update_layer`.
#[derive(Debug, Clone)]
pub struct BuiltMasks {
    pub plan: MaskPlan,
    /// The CPU copy of the textures, aligned on `plan.textures`: what is uploaded, and what
    /// picking and the oracle read. Shared slice by slice with the versions the cells hold
    /// (`MaskVolume`): an update copies only the slices it writes.
    pub masks: Arc<Vec<MaskVolume>>,
    /// The objects given to the build (then admitted by updates, `admit_segments`): the object
    /// indices of `plan`.
    pub keys: Vec<SurfaceKey>,
    /// Native box of each object (`None`: nothing to draw when built), aligned on `keys`.
    pub boxes: Vec<Option<IndexBox>>,
    /// The edited layer when the masks were planned.
    pub edited_layer: Option<u32>,
    /// Sync mark of each segmentation layer read: the `next_stamp` taken before the build (or
    /// its last update) read it; its slices of newer stamp were written since.
    pub synced: BTreeMap<u32, u64>,
    /// `SegmentationState::map_generation` of each layer read (set by the store).
    pub generations: BTreeMap<u32, u64>,
    /// The layers read with their fractions: their channels hold fractions, drawn at the
    /// iso-level of their window; the others' 0 or 255, drawn at `BINARY_ISO`. Unchanged by
    /// the updates (a layer made binary or given fractions has a new `map_generation`: built
    /// again).
    pub fractional: BTreeSet<u32>,
}

impl BuiltMasks {
    /// What the masks hold: the input of `needs_rebuild`.
    pub fn summary(&self) -> SurfaceBuilt {
        SurfaceBuilt::of_plan(
            &self.keys,
            &self.boxes,
            &self.plan,
            self.edited_layer,
            self.generations.clone(),
        )
    }

    /// Texture and channel of object `object` (an index into `keys`), if it has one.
    fn place(&self, object: usize) -> Option<(usize, usize)> {
        self.plan
            .textures
            .iter()
            .enumerate()
            .find_map(|(t, planned)| {
                planned
                    .objects
                    .iter()
                    .position(|&o| o == object)
                    .map(|channel| (t, channel))
            })
    }
}

/// Where a build stands after a step.
#[derive(Debug)]
pub enum BuildStep {
    /// `done` of about `total` units of work (`total` only shrinks: the share never goes back).
    Working {
        done: usize,
        total: usize,
    },
    Done(BuiltMasks),
}

/// The step a build is at.
enum Phase {
    /// Boxes of source `source`: slice `slice` of the labelmap of a layer, or the structure.
    Boxes {
        source: usize,
        slice: usize,
    },
    /// `plan_masks`.
    Plan,
    /// Texture `texture` started (its slices are made by `Coverage`).
    Allocate {
        texture: usize,
    },
    /// The raster of the `next`-th structure of texture `texture`.
    Rasters {
        texture: usize,
        next: usize,
    },
    /// Slice `slice` of texture `texture`.
    Coverage {
        texture: usize,
        slice: usize,
    },
    Finished,
    /// The masks were given away.
    Taken,
}

/// What a texture of the plan reads.
struct TextureWork {
    /// Its segments, by layer: (number, channel).
    layers: Vec<(u32, Vec<(u8, usize)>)>,
    /// Its structures: (channel, source).
    structures: Vec<(usize, usize)>,
    /// Their rasters: (channel, raster).
    rasters: Vec<(usize, RoiRaster)>,
}

/// A build of the masks of a CT's shown objects, by steps of a few milliseconds (spec §4): the
/// boxes of the segments layer by layer and slice by slice, the boxes of the structures, the
/// plan (`plan_masks`), then the coverage texture by texture, mask slice by mask slice, written
/// in the CPU copy. Each step does at least one unit of work and stops as soon as `more` says
/// so; the labelmaps are borrowed for one unit at a time (`LayerAccess`). Every layer read is
/// synced at the `next_stamp` taken when the build was made, before any read: whatever a stroke
/// writes meanwhile has a newer stamp and is caught by the update after it ends.
pub struct SurfaceBuild {
    native: NativeGrid,
    sources: Vec<SurfaceSource>,
    generation: u64,
    max_side: usize,
    mark: u64,
    keys: Vec<SurfaceKey>,
    /// Keys of each source.
    spans: Vec<Range<usize>>,
    /// Source of each key.
    owners: Vec<usize>,
    boxes: Vec<Option<IndexBox>>,
    /// Keys of the edited layer's shown segments.
    edited: Vec<usize>,
    edited_layer: Option<u32>,
    phase: Phase,
    plan: MaskPlan,
    /// The slices of each texture computed so far.
    textures: Vec<Vec<Arc<[u8]>>>,
    work: Vec<TextureWork>,
    /// Layers read with their fractions.
    fractional: BTreeSet<u32>,
    done: usize,
    total: usize,
}

impl SurfaceBuild {
    /// A build of the objects of `sources` on the native grid of the CT, `generation` naming it
    /// (a newer one supersedes it), its textures at most `max_side` texels along each axis.
    pub fn new(
        native: NativeGrid,
        sources: Vec<SurfaceSource>,
        generation: u64,
        max_side: usize,
    ) -> SurfaceBuild {
        let mark = next_stamp();
        let (mut keys, mut spans, mut owners, mut edited) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut edited_layer = None;
        let (mut box_units, mut structures) = (0, 0);
        for (i, source) in sources.iter().enumerate() {
            let start = keys.len();
            match source {
                SurfaceSource::Segments {
                    layer,
                    numbers,
                    edited: is_edited,
                } => {
                    if *is_edited {
                        edited_layer = Some(*layer);
                        edited.extend(start..start + numbers.len());
                    }
                    box_units += if numbers.is_empty() {
                        1
                    } else {
                        native.dims[2]
                    };
                    keys.extend(numbers.iter().map(|&number| SurfaceKey::Segment {
                        layer: *layer,
                        number,
                    }));
                }
                SurfaceSource::Structure { key, .. } => {
                    structures += 1;
                    keys.push(key.clone());
                }
            }
            owners.extend(std::iter::repeat_n(i, keys.len() - start));
            spans.push(start..keys.len());
        }
        // An upper bound of the coverage: no more textures than objects, nor slices than the
        // CT's, a raster per structure.
        let textures = keys.len().min(MASK_TEXTURES);
        let total = box_units + structures + 1 + textures * (1 + native.dims[2]) + structures;
        SurfaceBuild {
            native,
            boxes: vec![None; keys.len()],
            sources,
            generation,
            max_side,
            mark,
            keys,
            spans,
            owners,
            edited,
            edited_layer,
            phase: Phase::Boxes {
                source: 0,
                slice: 0,
            },
            plan: MaskPlan::default(),
            textures: Vec::new(),
            work: Vec::new(),
            fractional: BTreeSet::new(),
            done: 0,
            total,
        }
    }

    /// The number the build was made with.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Does units of work until the masks are done or `more` says to stop (asked after each
    /// unit: at least one per step).
    pub fn step(&mut self, layers: &dyn LayerAccess, more: &mut dyn FnMut() -> bool) -> BuildStep {
        loop {
            match self.phase {
                Phase::Finished => return self.finish(),
                Phase::Taken => {
                    return BuildStep::Working {
                        done: self.total,
                        total: self.total,
                    };
                }
                _ => {}
            }
            self.unit(layers);
            self.done += 1;
            if !matches!(self.phase, Phase::Finished) && !more() {
                return BuildStep::Working {
                    done: self.done.min(self.total),
                    total: self.total,
                };
            }
        }
    }

    /// One unit of work, and the phase after it.
    fn unit(&mut self, layers: &dyn LayerAccess) {
        match self.phase {
            Phase::Boxes { source, slice } => self.boxes_unit(layers, source, slice),
            Phase::Plan => self.plan_unit(),
            Phase::Allocate { texture } => {
                let slices = self.plan.textures[texture].grid.dims[2];
                self.textures.push(Vec::with_capacity(slices));
                self.phase = self.after_rasters(texture, 0);
            }
            Phase::Rasters { texture, next } => {
                let grid = self.plan.textures[texture].grid;
                let (channel, source) = self.work[texture].structures[next];
                if let Some(SurfaceSource::Structure {
                    key: SurfaceKey::Structure { roi, .. },
                    geometry,
                }) = self.sources.get(source)
                    && let Some(roi) = geometry.roi(*roi)
                {
                    let raster = RoiRaster::new(roi, &grid);
                    self.work[texture].rasters.push((channel, raster));
                }
                self.phase = self.after_rasters(texture, next + 1);
            }
            Phase::Coverage { texture, slice } => {
                let grid = self.plan.textures[texture].grid;
                let len = grid.dims[0] * grid.dims[1] * MASK_CHANNELS;
                let work = &mut self.work[texture];
                let mut texels: Arc<[u8]> = std::iter::repeat_n(0u8, len).collect();
                if let Some(out) = Arc::get_mut(&mut texels) {
                    for (layer, objects) in &work.layers {
                        layers.with_layer(*layer, &mut |map, fractions| {
                            seg_coverage_slice(map, fractions, objects, &grid, slice, out);
                        });
                    }
                    for (channel, raster) in &mut work.rasters {
                        raster.slice(slice, *channel, out);
                    }
                }
                if let Some(slices) = self.textures.get_mut(texture)
                    && slices.len() == slice
                {
                    slices.push(texels);
                }
                self.phase = if slice + 1 < grid.dims[2] {
                    Phase::Coverage {
                        texture,
                        slice: slice + 1,
                    }
                } else {
                    self.next_texture(texture + 1)
                };
            }
            Phase::Finished | Phase::Taken => {}
        }
    }

    /// The boxes of source `source` (a slice of its layer's labelmap, or its structure).
    fn boxes_unit(&mut self, layers: &dyn LayerAccess, source: usize, slice: usize) {
        let next_source = |source: usize, sources: &[SurfaceSource]| {
            if source + 1 < sources.len() {
                Phase::Boxes {
                    source: source + 1,
                    slice: 0,
                }
            } else {
                Phase::Plan
            }
        };
        let Some(this) = self.sources.get(source) else {
            self.phase = Phase::Plan;
            return;
        };
        match this {
            SurfaceSource::Segments { layer, numbers, .. } => {
                let (mut next, mut fractional) = (None, false);
                let boxes = &mut self.boxes[self.spans[source].clone()];
                layers.with_layer(*layer, &mut |map, fractions| {
                    fractional = fractions.is_some();
                    if !numbers.is_empty() && slice < map.slices {
                        extend_layer_bounds(map, numbers, slice..slice + 1, boxes);
                        next = (slice + 1 < map.slices).then_some(slice + 1);
                    }
                });
                if fractional {
                    self.fractional.insert(*layer);
                } else {
                    self.fractional.remove(layer);
                }
                self.phase = match next {
                    Some(slice) => Phase::Boxes { source, slice },
                    None => next_source(source, &self.sources),
                };
            }
            SurfaceSource::Structure { key, geometry } => {
                let roi = match key {
                    SurfaceKey::Structure { roi, .. } => geometry.roi(*roi),
                    SurfaceKey::Segment { .. } => None,
                };
                self.boxes[self.spans[source].start] =
                    roi.and_then(|r| roi_bounds(r, &self.native));
                self.phase = next_source(source, &self.sources);
            }
        }
    }

    /// The plan of the boxes, and what each of its textures reads.
    fn plan_unit(&mut self) {
        self.plan = plan_masks(
            &self.native,
            &self.boxes,
            &self.edited,
            MASK_BUDGET_TEXELS,
            self.max_side,
        );
        self.work = self
            .plan
            .textures
            .iter()
            .map(|planned| {
                let mut work = TextureWork {
                    layers: Vec::new(),
                    structures: Vec::new(),
                    rasters: Vec::new(),
                };
                for (channel, &object) in planned.objects.iter().enumerate() {
                    match &self.keys[object] {
                        SurfaceKey::Segment { layer, number } => {
                            match work.layers.iter_mut().find(|(l, _)| l == layer) {
                                Some((_, list)) => list.push((*number, channel)),
                                None => work.layers.push((*layer, vec![(*number, channel)])),
                            }
                        }
                        SurfaceKey::Structure { .. } => {
                            work.structures.push((channel, self.owners[object]));
                        }
                    }
                }
                work
            })
            .collect();
        let left: usize = self
            .plan
            .textures
            .iter()
            .zip(&self.work)
            .map(|(t, w)| 1 + w.structures.len() + t.grid.dims[2])
            .sum();
        self.total = self.done + 1 + left;
        self.phase = self.next_texture(0);
    }

    /// The phase after the rasters of texture `texture` from its `next`-th structure.
    fn after_rasters(&self, texture: usize, next: usize) -> Phase {
        if next < self.work[texture].structures.len() {
            Phase::Rasters { texture, next }
        } else if self.plan.textures[texture].grid.dims[2] > 0 {
            Phase::Coverage { texture, slice: 0 }
        } else {
            self.next_texture(texture + 1)
        }
    }

    /// The phase that starts texture `texture`, or ends the build.
    fn next_texture(&self, texture: usize) -> Phase {
        if texture < self.plan.textures.len() {
            Phase::Allocate { texture }
        } else {
            Phase::Finished
        }
    }

    /// The masks, given once.
    fn finish(&mut self) -> BuildStep {
        self.phase = Phase::Taken;
        let plan = std::mem::take(&mut self.plan);
        let textures = std::mem::take(&mut self.textures);
        let masks: Vec<MaskVolume> = plan
            .textures
            .iter()
            .zip(textures)
            .map(|(planned, slices)| MaskVolume::from_slices(planned.grid, slices))
            .collect();
        let synced = self
            .sources
            .iter()
            .filter_map(|s| match s {
                SurfaceSource::Segments { layer, .. } => Some((*layer, self.mark)),
                SurfaceSource::Structure { .. } => None,
            })
            .collect();
        self.done = self.total;
        BuildStep::Done(BuiltMasks {
            plan,
            masks: Arc::new(masks),
            keys: std::mem::take(&mut self.keys),
            boxes: std::mem::take(&mut self.boxes),
            edited_layer: self.edited_layer,
            synced,
            generations: BTreeMap::new(),
            fractional: std::mem::take(&mut self.fractional),
        })
    }
}

/// What `update_layer` recomputes in one texture: its (number, channel) of the layer and the
/// ranges of its slices.
type TextureUpdate = (usize, Vec<(u8, usize)>, Vec<Range<usize>>);

/// An update cannot follow the stroke: the masks must be built again (a segment painted
/// without a free channel or texture, one grown out of its tight grid).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NeedsRebuild;

#[cfg(test)]
thread_local! {
    /// Native labelmap slices the updates read (`slices_holding`, `update_layer`), for the
    /// tests that bound the work of a frame.
    static UPDATE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Counts `slices` native slices read by an update (tests only).
fn count_reads(slices: usize) {
    #[cfg(test)]
    UPDATE_READS.with(|n| n.set(n.get() + slices));
    #[cfg(not(test))]
    let _ = slices;
}

/// The slices of `map` holding a voxel of one of the segments `numbers`.
pub fn slices_holding(map: &Labelmap, numbers: &[u8]) -> Vec<usize> {
    count_reads(map.slices);
    (0..map.slices)
        .filter(|&s| map.slice_labelled(s) > 0 && numbers.iter().any(|&n| map.slice_has(n, s)))
        .collect()
}

/// Gives the masks the segments `entering` (`entering_segments`: of the edited layer, shown
/// since the masks were built) as objects with nothing drawn yet. A painted one gets a free
/// channel of the edited layer's texture from the next `update_layer` of its layer, which must
/// then be given every slice holding it (`slices_holding`) on top of those written since: it is
/// computed in full. Keys already in the masks are left as they are.
pub fn admit_segments(built: &mut BuiltMasks, entering: &[SurfaceKey]) {
    for key in entering {
        if !built.keys.contains(key) {
            built.keys.push(key.clone());
            built.boxes.push(None);
        }
    }
}

/// Recomputes the masks `built` of the segments of layer `layer` (`map`, its fractions
/// `fractions`) on the native slices `slices` — every slice written since the layer was last
/// synced (`Labelmap::stamped_since` of `built.synced`), and every slice holding a segment
/// admitted since (`admit_segments`) —, channel by channel for that layer only, whole blocks of
/// each texture holding one of its segments (`dirty_mask_slices`); only those slices are copied
/// when a cell holds them (`MaskVolume::slice_mut`). A segment given empty (or admitted) and now
/// painted takes a free channel of the edited layer's texture. Returns the
/// mask slices changed, by texture, and syncs the layer at the `next_stamp` taken before it read
/// anything; on `NeedsRebuild` nothing is changed:
/// - a segment painted that finds no free channel (the edited layer without a texture yet —
///   its first stroke —, its texture full, or another layer);
/// - a segment on a tight grid painted out of the voxels it may fill there (`MaskGrid::room`).
///
/// A segment the plan left out (no channel) is never drawn, however it is painted.
pub fn update_layer(
    built: &mut BuiltMasks,
    layer: u32,
    map: &Labelmap,
    fractions: Option<&Labelmap>,
    slices: &[usize],
) -> Result<Vec<(usize, Range<usize>)>, NeedsRebuild> {
    let mark = next_stamp();
    let mut slices: Vec<usize> = slices.iter().copied().filter(|&s| s < map.slices).collect();
    slices.sort_unstable();
    slices.dedup();
    count_reads(slices.len());
    // The objects of the layer: (index into `keys`, number).
    let objects: Vec<(usize, u8)> = built
        .keys
        .iter()
        .enumerate()
        .filter_map(|(i, key)| match key {
            SurfaceKey::Segment { layer: l, number } if *l == layer => Some((i, *number)),
            _ => None,
        })
        .collect();
    // Their boxes within the slices.
    let numbers: Vec<u8> = objects.iter().map(|&(_, n)| n).collect();
    let mut found: Vec<Option<IndexBox>> = vec![None; numbers.len()];
    for &s in &slices {
        extend_layer_bounds(map, &numbers, s..s + 1, &mut found);
    }
    // Everything checked before anything changes.
    let mut entering = Vec::new();
    for (&(i, _), bounds) in objects.iter().zip(&found) {
        let Some(bounds) = bounds else {
            continue;
        };
        match built.place(i) {
            Some((t, _)) if Some(t) != built.plan.edited => {
                if !built.plan.textures[t].grid.room().contains(bounds) {
                    return Err(NeedsRebuild);
                }
            }
            Some(_) => {}
            None if built.boxes[i].is_none() => entering.push((i, *bounds)),
            None => {}
        }
    }
    if !entering.is_empty() {
        let texture = built
            .plan
            .edited
            .filter(|_| built.edited_layer == Some(layer))
            .ok_or(NeedsRebuild)?;
        let planned = &mut built.plan.textures[texture];
        if entering.len() > MASK_CHANNELS.saturating_sub(planned.objects.len()) {
            return Err(NeedsRebuild);
        }
        for &(i, bounds) in &entering {
            planned.objects.push(i);
            built.boxes[i] = Some(bounds);
        }
    }
    // The mask slices of each texture holding a segment of the layer: (texture, its
    // (number, channel) of the layer, ranges of slices).
    let mut work: Vec<TextureUpdate> = Vec::new();
    for (t, planned) in built.plan.textures.iter().enumerate() {
        let channels: Vec<(u8, usize)> = planned
            .objects
            .iter()
            .enumerate()
            .filter_map(|(channel, &o)| {
                objects
                    .iter()
                    .find(|&&(i, _)| i == o)
                    .map(|&(_, number)| (number, channel))
            })
            .collect();
        let ranges = dirty_mask_slices(&built.plan, t, &slices);
        if !channels.is_empty() && !ranges.is_empty() {
            work.push((t, channels, ranges));
        }
    }
    let mut changes = Vec::new();
    if !work.is_empty() {
        // The textures' slices are shared with the versions the cells hold: only those
        // written are copied (`MaskVolume::slice_mut`), the list of textures being cheap.
        let masks = Arc::make_mut(&mut built.masks);
        for (t, channels, ranges) in work {
            let Some(mask) = masks.get_mut(t) else {
                continue;
            };
            let grid = mask.grid;
            for range in ranges {
                for k in range.clone() {
                    if let Some(out) = mask.slice_mut(k) {
                        seg_coverage_slice(map, fractions, &channels, &grid, k, out);
                    }
                }
                changes.push((t, range));
            }
        }
    }
    built.synced.insert(layer, mark);
    Ok(changes)
}

/// The masks of a 3D cell's CT as the cell gets them (`SurfaceStore::state`).
#[derive(Debug, Clone)]
pub struct SurfaceSceneState {
    /// The CPU copy of the textures (empty before the first build), sharing its slices with
    /// the store's: holding it costs no copy, an update after it copies only the slices it
    /// writes.
    pub masks: Arc<Vec<MaskVolume>>,
    pub plan: MaskPlan,
    /// The objects of the masks, `plan`'s object indices (`surface_objects`).
    pub keys: Vec<SurfaceKey>,
    /// Every candidate as the tabs show it now (colours, eyes: uniforms), with the iso-level of
    /// what the masks hold (`drawn_isos`).
    pub candidates: Vec<SurfaceCandidate>,
    /// Incremented by each build and each update that changed texels.
    pub version: u64,
    /// Complete builds: a new plan, every slice to upload (an update or a layout change does
    /// not count).
    pub builds: u64,
    /// Texture slices changed by the updates since the last build, by version, oldest first
    /// (at most `MAX_CHANGES`).
    pub changes: Vec<(u64, usize, Range<usize>)>,
    /// A build running: (done, total) units of work.
    pub building: Option<(usize, usize)>,
    /// Visible candidates beyond `MAX_SURFACES` (`choose_shown`).
    pub dropped: usize,
    /// Shown objects the masks found no channel for (beside the edited layer's texture, the
    /// others share 12 channels).
    pub unplaced: usize,
    /// The visible candidates not drawn (`left_out`: beyond 16, or without a channel).
    pub left_out: Vec<SurfaceKey>,
    /// The masks are behind what the tabs show: a build running, stale or due (waiting for
    /// its calm), a stroke over not yet taken in, or segments of the edited layer to admit.
    /// The cell's `data-vrt-surfaces-ready` waits for it to be false.
    pub pending: bool,
}

impl PartialEq for SurfaceSceneState {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.masks, &other.masks)
            && self.version == other.version
            && self.builds == other.builds
            && self.building == other.building
            && self.dropped == other.dropped
            && self.unplaced == other.unplaced
            && self.left_out == other.left_out
            && self.pending == other.pending
            && self.keys == other.keys
            && self.plan == other.plan
            && self.candidates == other.candidates
            && self.changes == other.changes
    }
}

impl SurfaceSceneState {
    fn empty(candidates: Vec<SurfaceCandidate>) -> SurfaceSceneState {
        SurfaceSceneState {
            masks: Arc::new(Vec::new()),
            plan: MaskPlan::default(),
            keys: Vec::new(),
            candidates,
            version: 0,
            builds: 0,
            changes: Vec::new(),
            building: None,
            dropped: 0,
            unplaced: 0,
            left_out: Vec::new(),
            pending: false,
        }
    }

    /// Whether the cell draws `key` (its uniforms aside: the surfaces' switch and opacity): a
    /// candidate with its eye open, not left out (`left_out`).
    pub fn draws(&self, key: &SurfaceKey) -> bool {
        self.candidates.iter().any(|c| &c.key == key && c.visible) && !self.left_out.contains(key)
    }

    /// The texture slices to upload to go from version `uploaded` of the same build to this
    /// one; `None` when the changes kept do not go back that far (upload every slice).
    pub fn changes_since(&self, uploaded: u64) -> Option<Vec<(usize, Range<usize>)>> {
        if uploaded >= self.version {
            return Some(Vec::new());
        }
        let first = self.changes.first()?.0;
        (first <= uploaded + 1).then(|| {
            self.changes
                .iter()
                .filter(|(v, ..)| *v > uploaded)
                .map(|(_, t, r)| (*t, r.clone()))
                .collect()
        })
    }
}

/// What the workspace asks of the masks of a CT shown in 3D (`SurfaceStore::ensure`).
#[derive(Clone)]
pub struct SurfaceRequest {
    /// Every candidate of the CT: the segments of its layers, the structures of the sets drawn
    /// on it.
    pub candidates: Vec<SurfaceCandidate>,
    /// What the tabs show (`SurfaceWanted::of`).
    pub wanted: SurfaceWanted,
    /// What a build of the shown objects reads (`surface_sources`).
    pub sources: Vec<SurfaceSource>,
    /// The native grid of the CT.
    pub native: NativeGrid,
    /// The segmentation layers of the CT's store, bottom to top.
    pub layers: Vec<SegmentationState>,
}

impl SurfaceRequest {
    /// The request of `candidates` (layers then structure sets, as the tabs list them),
    /// `edited` being the edited layer, `generations` the `map_generation` of each layer and
    /// `geometry` the geometry of a structure set by SOP Instance UID (the structures of a set
    /// without one are no candidates: never built, they would be wanted for ever).
    pub fn of(
        mut candidates: Vec<SurfaceCandidate>,
        edited: Option<u32>,
        generations: BTreeMap<u32, u64>,
        geometry: impl Fn(&str) -> Option<Arc<StructureGeometry>>,
        native: NativeGrid,
        layers: Vec<SegmentationState>,
    ) -> SurfaceRequest {
        candidates.retain(|c| match &c.key {
            SurfaceKey::Structure { set, .. } => geometry(set).is_some(),
            SurfaceKey::Segment { .. } => true,
        });
        let shown = choose_shown(&candidates);
        let wanted = SurfaceWanted::of(&candidates, &shown, edited, generations);
        let sources = surface_sources(&candidates, &shown, edited, geometry);
        SurfaceRequest {
            candidates,
            wanted,
            sources,
            native,
            layers,
        }
    }
}

/// A build running, and what it was started from.
struct Running {
    build: SurfaceBuild,
    input: BuildInput,
    /// `settled` of each layer when it started: a stroke over since is updated after it.
    settled: BTreeMap<u32, u64>,
}

/// What a build is made of: another one supersedes a running build.
#[derive(Clone, PartialEq)]
struct BuildInput {
    native: NativeGrid,
    sources: Vec<SurfaceSource>,
    /// Map generations of the layers the sources read.
    generations: BTreeMap<u32, u64>,
    max_side: usize,
}

/// The masks of one CT and what the store knows of its layers.
struct SurfaceEntry {
    request: SurfaceRequest,
    /// When the request last changed in a way that may need a build (`None`: since the last
    /// run, which reads the time).
    changed_at: Option<f64>,
    /// `settled` and `map_generation` of each layer when its `settled` last moved: a
    /// generation changed during a stroke (a fractional layer made binary by its first step)
    /// counts once the stroke is over, never building again during it.
    seen: BTreeMap<u32, (u64, u64)>,
    built: Option<BuiltMasks>,
    /// `settled` of each layer of the masks they are up to date with.
    settled_at: BTreeMap<u32, u64>,
    /// An update could not follow a stroke: build again.
    stale: bool,
    /// The latest iso-level of each fractional layer (`SurfaceCandidate::fractional_iso`),
    /// kept while its masks hold its fractions (`drawn_isos`).
    fraction_isos: BTreeMap<u32, f32>,
    running: Option<Running>,
    /// Number of the last build started.
    generation: u64,
    version: u64,
    builds: u64,
    changes: Vec<(u64, usize, Range<usize>)>,
    building: Option<(usize, usize)>,
    /// `pending` of the scene last published.
    published_pending: bool,
}

impl SurfaceEntry {
    fn new(request: SurfaceRequest) -> SurfaceEntry {
        SurfaceEntry {
            changed_at: None,
            seen: BTreeMap::new(),
            built: None,
            settled_at: BTreeMap::new(),
            stale: false,
            fraction_isos: fraction_isos(&request.candidates, BTreeMap::new()),
            running: None,
            generation: 0,
            version: 0,
            builds: 0,
            changes: Vec::new(),
            building: None,
            published_pending: false,
            request,
        }
    }

    /// Takes `request`; returns whether what the cells see changed (the candidates).
    fn absorb(&mut self, request: SurfaceRequest) -> bool {
        let old = &self.request;
        let same_layers = old.layers.len() == request.layers.len()
            && old.layers.iter().zip(&request.layers).all(|(a, b)| a == b);
        if old.native != request.native
            || old.sources != request.sources
            || old.wanted != request.wanted
            || !same_layers
        {
            self.changed_at = None;
        }
        let seen = old.candidates != request.candidates;
        self.fraction_isos =
            fraction_isos(&request.candidates, std::mem::take(&mut self.fraction_isos));
        self.request = request;
        seen
    }

    fn scene(&self) -> SurfaceSceneState {
        let mut scene = SurfaceSceneState::empty(self.request.candidates.clone());
        let shown = choose_shown(&self.request.candidates);
        scene.dropped = shown.dropped;
        let mut no_channel = Vec::new();
        if let Some(built) = &self.built {
            scene.masks = built.masks.clone();
            scene.plan = built.plan.clone();
            scene.keys = built.keys.clone();
            drawn_isos(&mut scene.candidates, built, &self.fraction_isos);
            no_channel = built.summary().dropped;
            no_channel.retain(|key| self.request.wanted.shown.contains(key));
            scene.unplaced = no_channel.len();
        }
        scene.left_out = left_out(&self.request.candidates, &shown, &no_channel);
        scene.pending = self.pending();
        scene.version = self.version;
        scene.builds = self.builds;
        scene.changes = self.changes.clone();
        scene.building = self.building;
        scene
    }

    /// The scene, as published to the cells (`published_pending` follows it).
    fn publish(&mut self) -> SurfaceSceneState {
        let scene = self.scene();
        self.published_pending = scene.pending;
        scene
    }

    /// Whether the masks are behind the request (`SurfaceSceneState::pending`): a build
    /// running, stale or due (`needs_rebuild` of what `run` would ask, during its calm too), a
    /// stroke over since the last frame (its layer's `settled` moved: its update, or the build
    /// it needs, comes at the next one) or since the masks took it in (`settled_at`: a stroke
    /// over during a build), or segments of the edited layer to admit (`entering_segments`).
    fn pending(&self) -> bool {
        if self.running.is_some() || self.stale {
            return true;
        }
        let Some(built) = &self.built else {
            return true;
        };
        let marks = self.layer_marks();
        let stroke_over = marks.iter().any(|&(id, settled, _)| {
            self.seen.get(&id).is_some_and(|&(s, _)| s != settled)
                || (built.synced.contains_key(&id) && self.settled_at.get(&id) != Some(&settled))
        });
        if stroke_over {
            return true;
        }
        let mut wanted = self.request.wanted.clone();
        wanted.generations = self.seen.iter().map(|(&id, &(_, g))| (id, g)).collect();
        let summary = built.summary();
        needs_rebuild(&summary, &wanted) || !entering_segments(&summary, &wanted).is_empty()
    }

    /// The layers' `settled` and `map_generation` now, untracked: (id, settled, generation).
    fn layer_marks(&self) -> Vec<(u32, u64, u64)> {
        self.request
            .layers
            .iter()
            .map(|seg| untrack(|| (seg.id(), seg.settled(), seg.map_generation())))
            .collect()
    }

    /// One frame of work at time `now` (ms): unless a build is running or due, the updates
    /// after the strokes over and the admitted segments (`update`); then a build when one is
    /// due and the request has been calm for `REBUILD_DEBOUNCE_MS`, stepped while `more`.
    /// Returns (more frames wanted, the scene changed).
    fn run(&mut self, now: f64, more: &mut dyn FnMut() -> bool) -> (bool, bool) {
        let mut changed = false;
        let marks = self.layer_marks();
        for &(id, settled, generation) in &marks {
            match self.seen.get(&id) {
                Some(&(s, _)) if s == settled => {}
                Some(&(_, g)) => {
                    if g != generation {
                        self.changed_at = Some(now);
                    }
                    self.seen.insert(id, (settled, generation));
                }
                None => _ = self.seen.insert(id, (settled, generation)),
            }
        }
        self.seen.retain(|id, _| marks.iter().any(|m| m.0 == *id));
        let mut wanted = self.request.wanted.clone();
        wanted.generations = self.seen.iter().map(|(&id, &(_, g))| (id, g)).collect();
        // A build of what the request reads now supersedes one of something else.
        let input = BuildInput {
            native: self.request.native,
            generations: read_generations(&self.request.sources, &wanted.generations),
            sources: self.request.sources.clone(),
            max_side: max_texture_size(),
        };
        if self.running.as_ref().is_some_and(|r| r.input != input) {
            self.running = None;
            self.building = None;
            changed = true;
        }
        let due = |entry: &SurfaceEntry| {
            entry
                .built
                .as_ref()
                .is_none_or(|built| entry.stale || needs_rebuild(&built.summary(), &wanted))
        };
        // With a build running or due, an update would be thrown away (after `remove_segment`,
        // every slice of the layer): the build reads the strokes itself, those over since it
        // started are updated after it. Nothing is read meanwhile, frame after frame.
        if self.running.is_none() && !due(self) {
            changed |= self.update(now, &marks, &wanted);
        }
        let due = due(self);
        let changed_at = *self.changed_at.get_or_insert(now);
        let calm = now - changed_at >= REBUILD_DEBOUNCE_MS as f64;
        if due && calm && self.running.is_none() {
            self.generation += 1;
            let settled = marks.iter().map(|&(id, s, _)| (id, s)).collect();
            let build = SurfaceBuild::new(
                input.native,
                input.sources.clone(),
                self.generation,
                input.max_side,
            );
            self.running = Some(Running {
                build,
                input,
                settled,
            });
        }
        let mut busy = due && self.running.is_none();
        if let Some(running) = &mut self.running {
            busy = true;
            match running.build.step(&self.request.layers, more) {
                BuildStep::Working { done, total } => {
                    if self.building != Some((done, total)) {
                        self.building = Some((done, total));
                        changed = true;
                    }
                }
                BuildStep::Done(mut masks) => {
                    if running.build.generation() == self.generation {
                        masks.generations = running.input.generations.clone();
                        self.settled_at = std::mem::take(&mut running.settled);
                        self.built = Some(masks);
                        self.stale = false;
                        self.builds += 1;
                        self.version += 1;
                        self.changes.clear();
                    }
                    self.running = None;
                    self.building = None;
                    changed = true;
                }
            }
        }
        // The masks fall behind (a build due, waiting for its calm) or catch up: said at once.
        changed |= self.pending() != self.published_pending;
        (busy, changed)
    }

    /// The updates of the masks, when no build is running or due (`needs_rebuild` false: the
    /// edited layer's texture has a free channel for each segment entering it): the segments
    /// of the edited layer shown since they were built (`entering_segments`) admitted — the
    /// labelmap scanned once for them, `slices_holding` —, then every layer whose stroke is
    /// over since (`settled` moved) or which has a painted segment admitted, recomputed on its
    /// slices written since (`update_layer`), never one whose labelmap was replaced (a build
    /// follows). Returns whether texels or objects changed.
    fn update(&mut self, now: f64, marks: &[(u32, u64, u64)], wanted: &SurfaceWanted) -> bool {
        let layers: &[SegmentationState] = &self.request.layers;
        let Some(built) = self.built.as_mut() else {
            return false;
        };
        let mut changed = false;
        let entering = entering_segments(&built.summary(), wanted);
        // Slices holding the painted segments admitted, by layer: computed in full.
        let mut admitted: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        if let Some(layer) = built.edited_layer.filter(|_| !entering.is_empty()) {
            let numbers: Vec<u8> = entering
                .iter()
                .filter_map(|key| match key {
                    SurfaceKey::Segment { number, .. } => Some(*number),
                    SurfaceKey::Structure { .. } => None,
                })
                .collect();
            let mut holding = Vec::new();
            layers.with_layer(layer, &mut |map, _| holding = slices_holding(map, &numbers));
            admit_segments(built, &entering);
            changed = true;
            if !holding.is_empty() {
                admitted.insert(layer, holding);
            }
        }
        for &(id, settled, _) in marks {
            let Some(&synced) = built.synced.get(&id) else {
                continue;
            };
            let extra = admitted.remove(&id);
            if self.settled_at.get(&id) == Some(&settled) && extra.is_none() {
                continue;
            }
            self.settled_at.insert(id, settled);
            if wanted.generations.get(&id) != built.generations.get(&id) {
                continue;
            }
            let mut result = None;
            layers.with_layer(id, &mut |map, fractions| {
                let mut slices = map.stamped_since(synced);
                slices.extend(extra.iter().flatten());
                result = Some(update_layer(built, id, map, fractions, &slices));
            });
            match result {
                Some(Ok(changes)) if !changes.is_empty() => {
                    self.version += 1;
                    let version = self.version;
                    self.changes
                        .extend(changes.into_iter().map(|(t, r)| (version, t, r)));
                    // Whole versions only: a cell is given all of a version or none of it.
                    while self.changes.len() > MAX_CHANGES {
                        let oldest = self.changes[0].0;
                        self.changes.retain(|c| c.0 != oldest);
                    }
                    changed = true;
                }
                Some(Err(NeedsRebuild)) => {
                    self.stale = true;
                    self.changed_at = Some(now);
                }
                _ => {}
            }
        }
        changed
    }
}

/// `isos` (the latest iso-level of each fractional layer) with those of the fractional layers
/// of `candidates`, the layers that are none of theirs forgotten.
fn fraction_isos(
    candidates: &[SurfaceCandidate],
    mut isos: BTreeMap<u32, f32>,
) -> BTreeMap<u32, f32> {
    isos.retain(|&layer, _| candidates.iter().any(|c| c.key.layer() == Some(layer)));
    for c in candidates {
        if let (Some(layer), Some(iso)) = (c.key.layer(), c.fractional_iso) {
            isos.insert(layer, iso);
        }
    }
    isos
}

/// Gives the segments of `candidates` the iso-level of what the masks `built` hold of their
/// layer until they are built again: the window's (the candidate's, else the latest seen,
/// `isos`) for a layer read with its fractions — the first step of a stroke makes it binary,
/// its masks keep their fractions until the build after the stroke —, `BINARY_ISO` (`None`)
/// for a layer read binary (fractions loaded since: 0 and 255 until built again). The layers
/// the masks never read are left as they are (drawn by no channel).
fn drawn_isos(candidates: &mut [SurfaceCandidate], built: &BuiltMasks, isos: &BTreeMap<u32, f32>) {
    for c in candidates {
        let Some(layer) = c.key.layer().filter(|l| built.synced.contains_key(l)) else {
            continue;
        };
        c.fractional_iso = built.fractional.contains(&layer).then(|| {
            c.fractional_iso
                .or_else(|| isos.get(&layer).copied())
                .unwrap_or(BINARY_ISO)
        });
    }
}

/// The generations of the layers `sources` read, from `generations`.
fn read_generations(
    sources: &[SurfaceSource],
    generations: &BTreeMap<u32, u64>,
) -> BTreeMap<u32, u64> {
    sources
        .iter()
        .filter_map(|s| match s {
            SurfaceSource::Segments { layer, .. } => generations.get(layer).map(|&g| (*layer, g)),
            SurfaceSource::Structure { .. } => None,
        })
        .collect()
}

/// The surface masks of the workspace (`Copy`, created under its `Owner` like `VrtVolumes`):
/// for the CT of each visible 3D cell, the masks of its shown objects and their CPU copy (at most
/// `MASK_BUDGET_TEXELS`), kept across layout changes (a cell mounted again uploads them without
/// building), built by steps of `BUILD_SLICE_MS` per animation frame, after
/// `REBUILD_DEBOUNCE_MS` of calm when `needs_rebuild` says so, and updated without waiting once a
/// stroke is over (an update copies only the mask slices it writes; none while a build is
/// running or due). `retain` frees the others.
#[derive(Clone, Copy)]
pub struct SurfaceStore {
    scenes: RwSignal<HashMap<String, SurfaceSceneState>>,
    entries: StoredValue<HashMap<String, SurfaceEntry>>,
    /// An animation frame is requested (the browser only).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    scheduled: StoredValue<bool>,
}

impl Default for SurfaceStore {
    fn default() -> Self {
        SurfaceStore::new()
    }
}

impl SurfaceStore {
    /// To be called by the workspace: its owner keeps the masks.
    pub fn new() -> SurfaceStore {
        SurfaceStore {
            scenes: RwSignal::new(HashMap::new()),
            entries: StoredValue::new(HashMap::new()),
            scheduled: StoredValue::new(false),
        }
    }

    /// The masks the 3D cells of `base` (a CT series) should draw: what `request` asks for. The
    /// candidates reach the cells at once (an eye, a colour: the next image); the rest at the
    /// next animation frames (builds, updates). Cheap when nothing changed.
    pub fn ensure(&self, base: &str, request: SurfaceRequest) {
        let mut publish = None;
        self.entries
            .try_update_value(|entries| match entries.get_mut(base) {
                Some(entry) => {
                    // A new request, or one the masks are now behind (a stroke just over: its
                    // update comes at the next frame).
                    let seen = entry.absorb(request);
                    if seen || entry.pending() != entry.published_pending {
                        publish = Some(entry.publish());
                    }
                }
                None => {
                    let mut entry = SurfaceEntry::new(request);
                    publish = Some(entry.publish());
                    entries.insert(base.to_owned(), entry);
                }
            });
        if let Some(scene) = publish {
            self.scenes
                .try_update(|m| _ = m.insert(base.to_owned(), scene));
        }
        self.schedule();
    }

    /// The masks of `base` (tracked).
    pub fn state(&self, base: &str) -> Option<SurfaceSceneState> {
        self.scenes.with(|m| m.get(base).cloned())
    }

    /// Forgets the masks of the series not in `bases` (a 3D cell closed, hidden or replaced).
    pub fn retain(&self, bases: &[String]) {
        let removed = self
            .entries
            .try_update_value(|m| {
                let before = m.len();
                m.retain(|base, _| bases.contains(base));
                before != m.len()
            })
            .unwrap_or(false);
        let stale = self
            .scenes
            .try_with_untracked(|m| m.keys().any(|base| !bases.contains(base)))
            .unwrap_or(false);
        if removed || stale {
            self.scenes
                .try_update(|m| m.retain(|base, _| bases.contains(base)));
        }
    }

    /// One frame of work at time `now` (ms) on every CT, the builds stepped while `more`;
    /// returns whether more frames are wanted (a build running or waiting for calm).
    pub fn run(&self, now: f64, more: &mut dyn FnMut() -> bool) -> bool {
        let mut busy = false;
        let mut published = Vec::new();
        self.entries.try_update_value(|entries| {
            for (base, entry) in entries.iter_mut() {
                let (wanted, changed) = entry.run(now, more);
                busy |= wanted;
                if changed {
                    published.push((base.clone(), entry.publish()));
                }
            }
        });
        if !published.is_empty() {
            self.scenes.try_update(|m| {
                for (base, scene) in published {
                    m.insert(base, scene);
                }
            });
        }
        busy
    }

    /// Runs `run` at the next animation frame, `BUILD_SLICE_MS` of it, then at the following
    /// ones while it wants more; one frame requested at a time. Natively (tests), nothing: the
    /// tests call `run`.
    fn schedule(&self) {
        #[cfg(target_arch = "wasm32")]
        {
            let store = *self;
            if store.scheduled.try_get_value() != Some(false) {
                return;
            }
            store.scheduled.set_value(true);
            request_animation_frame(move || {
                if store
                    .scheduled
                    .try_update_value(|scheduled| *scheduled = false)
                    .is_none()
                {
                    return;
                }
                let start = js_sys::Date::now();
                let more = store.run(start, &mut || js_sys::Date::now() - start < BUILD_SLICE_MS);
                if more {
                    store.schedule();
                }
            });
        }
    }

    /// Number of CTs whose masks are kept.
    #[cfg(test)]
    fn entries(&self) -> usize {
        self.entries.with_value(HashMap::len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, set_lang};
    use oxideviewer_core::geometry::Vec3;
    use oxideviewer_core::rtstruct::{Contour, ContourKind, GeometryReference, Roi, RtStruct};
    use oxideviewer_core::seg::VoxelChange;
    use oxideviewer_core::vrt::mask::{MASK_BUDGET_TEXELS, plan_masks};
    use std::cell::Cell;

    fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    fn axial(dims: [usize; 3], spacing: [f64; 3]) -> NativeGrid {
        NativeGrid {
            dims,
            origin: v(-128.0, -128.0, 0.0),
            axes: [v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0)],
            spacing,
        }
    }

    /// The seed's CT: 256 × 256 × 64, 1 mm pixels, 2 mm slices.
    fn seed() -> NativeGrid {
        axial([256, 256, 64], [1.0, 1.0, 2.0])
    }

    /// A chest CT: 512 × 512 × 300, 0.7 mm pixels, 2.5 mm slices.
    fn chest() -> NativeGrid {
        axial([512, 512, 300], [0.7, 0.7, 2.5])
    }

    fn b(lo: [usize; 3], hi: [usize; 3]) -> Option<IndexBox> {
        Some(IndexBox { lo, hi })
    }

    fn square(z: f64, x0: f64, x1: f64) -> Vec<Vec3> {
        vec![v(x0, x0, z), v(x1, x0, z), v(x1, x1, z), v(x0, x1, z)]
    }

    fn contour(kind: ContourKind, points: Vec<Vec3>) -> Contour {
        Contour {
            kind,
            points,
            image: None,
        }
    }

    fn closed(points: Vec<Vec3>) -> Contour {
        contour(ContourKind::ClosedPlanar, points)
    }

    /// The structures of `oxideviewer-seed --with-rtstruct` (squares for the round ones) on
    /// the seed's CT, in frame `F`.
    fn seed_structures() -> StructureGeometry {
        let roi = |number: i32, name: &str, kind: &str, color, contours| Roi {
            number,
            name: name.into(),
            frame_of_reference_uid: Some("F".into()),
            color,
            interpreted_type: Some(kind.into()),
            contours,
            ..Roi::default()
        };
        let z = |k: usize| 2.0 * k as f64;
        let mut other = roi(
            7,
            "Autre repère",
            "ORGAN",
            Some([255, 0, 255]),
            vec![closed(square(64.0, -20.5, 20.5))],
        );
        other.frame_of_reference_uid = Some("G".into());
        let rt = RtStruct {
            frame_of_reference_uids: vec!["F".into()],
            rois: vec![
                roi(
                    1,
                    "Corps",
                    "EXTERNAL",
                    Some([0, 255, 0]),
                    (0..64)
                        .map(|k| closed(square(z(k), -110.0, 110.0)))
                        .collect(),
                ),
                roi(
                    2,
                    "GTV",
                    "GTV",
                    Some([255, 0, 0]),
                    (18..=46)
                        .map(|k| closed(square(z(k), -30.0, 30.0)))
                        .collect(),
                ),
                roi(
                    3,
                    "Anneau",
                    "ORGAN",
                    None,
                    (10..=15)
                        .flat_map(|k| {
                            [
                                closed(square(z(k), 39.5, 79.5)),
                                closed(square(z(k), 49.5, 69.5)),
                            ]
                        })
                        .collect(),
                ),
                roi(
                    4,
                    "Isocentre",
                    "ISOCENTER",
                    Some([255, 255, 255]),
                    vec![contour(ContourKind::Point, vec![v(0.0, 0.0, 64.0)])],
                ),
                roi(
                    5,
                    "Lacunaire",
                    "AVOIDANCE",
                    Some([255, 255, 0]),
                    [50, 55]
                        .into_iter()
                        .map(|k| closed(square(z(k), -80.5, -60.5)))
                        .collect(),
                ),
                roi(
                    6,
                    "Trajet",
                    "CONTROL",
                    Some([0, 128, 255]),
                    vec![contour(
                        ContourKind::OpenPlanar,
                        vec![
                            v(-100.0, 0.0, 64.0),
                            v(-40.0, 0.0, 64.0),
                            v(-40.0, 40.0, 64.0),
                        ],
                    )],
                ),
                other,
            ],
            ..RtStruct::default()
        };
        StructureGeometry::build(
            &rt,
            &GeometryReference {
                frame_of_reference_uid: Some("F".into()),
                normal: Some(v(0.0, 0.0, 1.0)),
                spacing: Some(2.0),
            },
        )
    }

    fn segment(number: u8, visible: bool) -> Segment {
        Segment {
            visible,
            ..Segment::new(number)
        }
    }

    fn seg_key(layer: u32, number: u8) -> SurfaceKey {
        SurfaceKey::Segment { layer, number }
    }

    fn rt_key(roi: i32) -> SurfaceKey {
        SurfaceKey::Structure {
            set: "RT".into(),
            roi,
        }
    }

    fn structure(roi: i32, external: bool, visible: bool) -> SurfaceCandidate {
        SurfaceCandidate {
            key: rt_key(roi),
            name: format!("ROI {roi}"),
            source: "Structures".into(),
            rgb: [10, 20, 30],
            external,
            visible,
            edited: false,
            fractional_iso: None,
            oblique_planes: 0,
        }
    }

    fn names(candidates: &[SurfaceCandidate], shown: &Shown) -> Vec<String> {
        shown
            .shown
            .iter()
            .map(|&i| candidates[i].name.clone())
            .collect()
    }

    #[test]
    fn candidates_of_the_seed() {
        let geometry = seed_structures();
        let hidden = BTreeSet::from([5]);
        let list = structure_candidates("RT", "Structures", &geometry, &hidden, &seed());
        let named: Vec<&str> = list.iter().map(|c| c.name.as_str()).collect();
        // Neither `Autre repère` (another frame), `Isocentre` (a point) nor `Trajet` (open).
        assert_eq!(named, ["Corps", "GTV", "Anneau", "Lacunaire"]);
        assert_eq!(list[2].rgb, [67, 99, 216]);
        assert_eq!(list[0].key, rt_key(1));
        assert_eq!(
            list.iter().map(|c| c.external).collect::<Vec<_>>(),
            [true, false, false, false]
        );
        assert_eq!(
            list.iter().map(|c| c.visible).collect::<Vec<_>>(),
            [true, true, true, false]
        );
        assert!(
            list.iter()
                .all(|c| c.source == "Structures" && c.oblique_planes == 0)
        );
        assert!(list.iter().all(|c| !c.edited && c.fractional_iso.is_none()));
        // Seen from a CT whose slices are sagittal, every plane is oblique: no candidate.
        let mut sagittal = seed();
        sagittal.axes = [v(0.0, 1.0, 0.0), v(0.0, 0.0, -1.0), v(1.0, 0.0, 0.0)];
        assert!(structure_candidates("RT", "S", &geometry, &hidden, &sagittal).is_empty());
        // A structure with one plane tilted by 10°: counted, still a candidate.
        let mut tilted = geometry.clone();
        let (s, c) = 10f64.to_radians().sin_cos();
        tilted.rois[1].planes[0].normal = v(0.0, s, c);
        let list = structure_candidates("RT", "S", &tilted, &hidden, &seed());
        assert_eq!((list[1].name.as_str(), list[1].oblique_planes), ("GTV", 1));

        // Segments: one per segment, visible with their layer, by number.
        let segments = [segment(3, true), segment(1, true), segment(2, false)];
        let list = segment_candidates(7, "Calque", &segments, true, true, Some(0.25));
        assert_eq!(
            list.iter().map(|c| c.key.clone()).collect::<Vec<_>>(),
            [seg_key(7, 1), seg_key(7, 2), seg_key(7, 3)]
        );
        assert_eq!(
            list.iter().map(|c| c.visible).collect::<Vec<_>>(),
            [true, false, true]
        );
        assert_eq!(
            (list[0].name.as_str(), list[0].source.as_str()),
            ("Segment 1", "Calque")
        );
        assert_eq!(list[0].rgb, Segment::new(1).color);
        assert!(
            list.iter()
                .all(|c| c.edited && c.fractional_iso == Some(0.25))
        );
        let hidden_layer = segment_candidates(7, "Calque", &segments, false, false, None);
        assert!(hidden_layer.iter().all(|c| !c.visible && !c.edited));
        // Iso-levels of a layer.
        let display = FractionDisplay::default();
        assert_eq!(layer_iso(false, &display), None);
        assert_eq!(layer_iso(true, &display), Some(0.5));
        let quarter = display.with_window(0.25, 1.0);
        assert_eq!(layer_iso(true, &quarter), Some(63.5 / 255.0));
    }

    #[test]
    fn attrs_name_the_keys() {
        assert_eq!(seg_key(3, 2).attr(&[]), "seg:3:2");
        let one = ["RT".to_string()];
        assert_eq!(rt_key(5).attr(&one), "rt:5");
        let two = ["A".to_string(), "RT".to_string()];
        assert_eq!(rt_key(5).attr(&two), "rt:2:5");
        assert_eq!(seg_key(3, 2).layer(), Some(3));
        assert_eq!(rt_key(5).layer(), None);
    }

    #[test]
    fn choose_shown_order_and_cap() {
        // Given out of order: a structure, the body, layer 9 then layer 4 (bottom to top).
        let mut list = vec![structure(2, false, true), structure(1, true, true)];
        list.extend(segment_candidates(
            9,
            "Haut",
            &[segment(2, true), segment(1, true)],
            true,
            false,
            None,
        ));
        list.extend(segment_candidates(
            4,
            "Bas",
            &[segment(1, true), segment(2, false)],
            true,
            true,
            None,
        ));
        let mut other = structure(3, false, true);
        other.key = SurfaceKey::Structure {
            set: "Second".into(),
            roi: 1,
        };
        list.push(other);
        let shown = choose_shown(&list);
        let keys: Vec<SurfaceKey> = shown.shown.iter().map(|&i| list[i].key.clone()).collect();
        assert_eq!(
            keys,
            [
                seg_key(9, 1),
                seg_key(9, 2),
                seg_key(4, 1),
                rt_key(2),
                SurfaceKey::Structure {
                    set: "Second".into(),
                    roi: 1
                },
                rt_key(1),
            ]
        );
        assert_eq!(shown.dropped, 0);
        // 18 visible structures, the body first in the file: 16 shown, the body left out first.
        let mut many = vec![structure(1, true, true)];
        many.extend((2..=18).map(|n| structure(n, false, true)));
        many.push(structure(19, false, false));
        let shown = choose_shown(&many);
        assert_eq!((shown.shown.len(), shown.dropped), (16, 2));
        assert_eq!(
            names(&many, &shown),
            (2..=17).map(|n| format!("ROI {n}")).collect::<Vec<_>>()
        );
        // Nothing visible, nothing shown.
        assert_eq!(choose_shown(&many[18..]), Shown::default());
    }

    #[test]
    fn left_out_names_the_rows() {
        // 18 visible structures (the body first) and a hidden one: the body and the last
        // beyond 16, in the candidates' order; the hidden one never.
        let mut many = vec![structure(1, true, true)];
        many.extend((2..=18).map(|n| structure(n, false, true)));
        many.push(structure(19, false, false));
        let shown = choose_shown(&many);
        assert_eq!(left_out(&many, &shown, &[]), [rt_key(1), rt_key(18)]);
        // A shown object without a channel too; a hidden one or a stranger, never.
        assert_eq!(
            left_out(&many, &shown, &[rt_key(5), rt_key(19), rt_key(40)]),
            [rt_key(1), rt_key(5), rt_key(18)]
        );
        // All drawn: none.
        let few = &many[..3];
        assert_eq!(
            left_out(few, &choose_shown(few), &[]),
            Vec::<SurfaceKey>::new()
        );
    }

    #[test]
    fn surface_objects_alpha() {
        let mut list = vec![structure(1, true, true), structure(2, false, true)];
        list.push(structure(3, false, false));
        list.extend(segment_candidates(
            4,
            "Probabilité",
            &[segment(1, true)],
            true,
            false,
            Some(63.5 / 255.0),
        ));
        let keys: Vec<SurfaceKey> = list.iter().map(|c| c.key.clone()).collect();
        let boxes = [
            b([18, 18, 0], [238, 238, 63]),
            b([98, 98, 18], [158, 158, 46]),
            b([168, 168, 10], [207, 207, 15]),
            b([48, 48, 50], [67, 67, 55]),
        ];
        let plan = plan_masks(&seed(), &boxes, &[], MASK_BUDGET_TEXELS, 2048);
        let mut state = VrtState::new("ct", oxideviewer_core::vrt::Modality3d::Ct);
        let objects = surface_objects(&list, &keys, &plan, &state);
        let alpha: Vec<f32> = objects.iter().map(|o| o.alpha).collect();
        assert_eq!(alpha, [0.1, 0.4, 0.0, 0.4]);
        assert_eq!(
            objects.iter().map(|o| o.pickable).collect::<Vec<_>>(),
            [false, true, true, true]
        );
        assert_eq!(
            objects.iter().map(|o| o.iso).collect::<Vec<_>>(),
            [0.5, 0.5, 0.5, 63.5 / 255.0]
        );
        assert_eq!(
            objects
                .iter()
                .map(|o| (o.texture, o.channel))
                .collect::<Vec<_>>(),
            [(0, 0), (1, 0), (2, 0), (3, 0)]
        );
        assert_eq!(objects[1].rgb, [10, 20, 30]);
        // The slider and the switch.
        state.surface_opacity = 0.8;
        let objects = surface_objects(&list, &keys, &plan, &state);
        assert_eq!(objects[0].alpha, 0.2);
        assert_eq!(objects[1].alpha, 0.8);
        state.surfaces_visible = false;
        assert!(
            surface_objects(&list, &keys, &plan, &state)
                .iter()
                .all(|o| o.alpha == 0.0)
        );
        state.surfaces_visible = true;
        state.surface_opacity = f32::NAN;
        assert!(
            surface_objects(&list, &keys, &plan, &state)
                .iter()
                .all(|o| o.alpha == 0.0)
        );
        // An object of the masks that is no candidate any more is not drawn.
        state.surface_opacity = 0.4;
        let objects = surface_objects(&list[1..], &keys, &plan, &state);
        assert_eq!((objects[0].alpha, objects[0].pickable), (0.0, false));
        assert_eq!(objects[1].alpha, 0.4);
    }

    /// Masks of `keys` planned from `boxes` on the seed's CT, `edited` the edited layer's
    /// indices.
    fn built(
        keys: &[SurfaceKey],
        boxes: &[Option<IndexBox>],
        edited: &[usize],
        edited_layer: Option<u32>,
    ) -> SurfaceBuilt {
        let plan = plan_masks(&seed(), boxes, edited, MASK_BUDGET_TEXELS, 2048);
        SurfaceBuilt::of_plan(
            keys,
            boxes,
            &plan,
            edited_layer,
            BTreeMap::from([(1, 0), (2, 0)]),
        )
    }

    fn wanted(
        shown: &[SurfaceKey],
        candidates: &[SurfaceKey],
        edited: Option<u32>,
    ) -> SurfaceWanted {
        SurfaceWanted {
            shown: shown.to_vec(),
            candidates: candidates.to_vec(),
            edited_layer: edited,
            generations: BTreeMap::from([(1, 0), (2, 0)]),
        }
    }

    #[test]
    fn needs_rebuild_cases() {
        // Layer 1 edited with one painted segment, layer 2 read-only, and a structure.
        let keys = [seg_key(1, 1), seg_key(2, 1), rt_key(1)];
        let boxes = [
            b([10, 10, 5], [12, 12, 5]),
            b([100, 100, 20], [110, 110, 25]),
            b([18, 18, 0], [238, 238, 63]),
        ];
        let masks = built(&keys, &boxes, &[0], Some(1));
        assert_eq!(masks.keys.len(), 3);
        assert_eq!((masks.edited_layer, masks.edited_free), (Some(1), 3));
        let all: Vec<SurfaceKey> = keys
            .iter()
            .cloned()
            .chain([seg_key(1, 2), seg_key(1, 3), seg_key(1, 4), seg_key(1, 5)])
            .chain([seg_key(2, 2), rt_key(2)])
            .collect();
        let same = wanted(&keys, &all, Some(1));
        assert!(!needs_rebuild(&masks, &same));
        // A shown object absent from the masks: a structure, a segment of another layer.
        assert!(needs_rebuild(
            &masks,
            &wanted(&[keys.as_slice(), &[rt_key(2)]].concat(), &all, Some(1))
        ));
        assert!(needs_rebuild(
            &masks,
            &wanted(&[keys.as_slice(), &[seg_key(2, 2)]].concat(), &all, Some(1))
        ));
        // A segment of the edited layer enters a free channel: no build, as long as there are
        // channels for all of them.
        let entering = wanted(&[keys.as_slice(), &[seg_key(1, 2)]].concat(), &all, Some(1));
        assert!(!needs_rebuild(&masks, &entering));
        assert_eq!(entering_segments(&masks, &entering), [seg_key(1, 2)]);
        let three = [
            keys.as_slice(),
            &[seg_key(1, 2), seg_key(1, 3), seg_key(1, 4)],
        ]
        .concat();
        assert!(!needs_rebuild(&masks, &wanted(&three, &all, Some(1))));
        let four = [three.as_slice(), &[seg_key(1, 5)]].concat();
        assert!(needs_rebuild(&masks, &wanted(&four, &all, Some(1))));
        // Its texture full: the fifth segment rebuilds.
        let segments: Vec<SurfaceKey> = (1..=4).map(|n| seg_key(1, n)).collect();
        let small: Vec<Option<IndexBox>> = (0..4).map(|k| b([k, 0, 0], [k, 0, 0])).collect();
        let full = built(&segments, &small, &[0, 1, 2, 3], Some(1));
        assert_eq!(full.edited_free, 0);
        assert!(!needs_rebuild(&full, &wanted(&segments, &all, Some(1))));
        let fifth = [segments.as_slice(), &[seg_key(1, 5)]].concat();
        assert!(needs_rebuild(&full, &wanted(&fifth, &all, Some(1))));
        // Another edited layer.
        assert!(needs_rebuild(&masks, &wanted(&keys, &all, Some(2))));
        assert!(needs_rebuild(&masks, &wanted(&keys, &all, None)));
        // A labelmap replaced whole, even of a hidden layer; a layer the build never read
        // does not count.
        let mut replaced = same.clone();
        replaced.generations.insert(2, 1);
        assert!(needs_rebuild(&masks, &replaced));
        let mut added = same.clone();
        added.generations.insert(3, 5);
        assert!(!needs_rebuild(&masks, &added));
        // An object hidden: uniforms only; shown again: still in the masks.
        assert!(!needs_rebuild(&masks, &wanted(&keys[..2], &all, Some(1))));
        assert!(!needs_rebuild(&masks, &wanted(&[], &all, Some(1))));
        // An object removed (its structure set closed): its channel is freed.
        assert!(needs_rebuild(
            &masks,
            &wanted(&keys[..2], &all[..2], Some(1))
        ));
        // An empty layer (its segment not painted): no texture, no build for it, ever.
        let empty = built(&[seg_key(1, 1)], &[None], &[0], Some(1));
        assert_eq!((empty.keys.len(), empty.empty.len()), (0, 1));
        assert!(!needs_rebuild(
            &empty,
            &wanted(&[seg_key(1, 1)], &all, Some(1))
        ));
        // ... but a segment added to it does (no channel to enter).
        let added = [seg_key(1, 1), seg_key(1, 2)];
        assert!(needs_rebuild(&empty, &wanted(&added, &all, Some(1))));
        // A structure outside the CT: nothing to draw, never built again for it.
        let outside = built(&[rt_key(1)], &[None], &[], Some(1));
        assert!(!needs_rebuild(
            &outside,
            &wanted(&[rt_key(1)], &all, Some(1))
        ));
    }

    #[test]
    fn edited_channels_are_consistent() {
        // The edited layer's segment and 13 small structures far apart on a chest CT: the
        // edited texture keeps three free channels, the structures share twelve, one dropped.
        let mut keys = vec![seg_key(1, 1)];
        let mut boxes = vec![b([10, 10, 5], [12, 12, 5])];
        for k in 0..13 {
            let (c, r) = (20 + 120 * (k % 4), 20 + 120 * (k / 4 % 4));
            keys.push(rt_key(k as i32 + 1));
            boxes.push(b([c, r, 100], [c + 3, r + 3, 103]));
        }
        let plan = plan_masks(&chest(), &boxes, &[0], MASK_BUDGET_TEXELS, 2048);
        let masks = SurfaceBuilt::of_plan(&keys, &boxes, &plan, Some(1), BTreeMap::new());
        assert_eq!((masks.keys.len(), masks.dropped.len()), (13, 1));
        assert_eq!(masks.edited_free, 3);
        let all = [keys.as_slice(), &[seg_key(1, 2)]].concat();
        let mut now = wanted(&keys, &all, Some(1));
        now.generations.clear();
        // The dropped structure stays shown: building again would drop it again.
        assert!(!needs_rebuild(&masks, &now));
        // A new segment of the edited layer takes a free channel, never the structure's.
        let mut entering = now.clone();
        entering.shown.push(seg_key(1, 2));
        assert!(!needs_rebuild(&masks, &entering));
        // A structure of the masks hidden: its channel would hold the dropped one.
        let hidden = masks.keys.iter().find(|k| k.layer().is_none()).unwrap();
        now.shown.retain(|k| k != hidden);
        assert!(needs_rebuild(&masks, &now));
        // Once built for that, nothing more.
        let shown_boxes: Vec<Option<IndexBox>> = keys
            .iter()
            .zip(&boxes)
            .filter(|(k, _)| now.shown.contains(k))
            .map(|(_, b)| *b)
            .collect();
        let edited: Vec<usize> = vec![0];
        let plan = plan_masks(&chest(), &shown_boxes, &edited, MASK_BUDGET_TEXELS, 2048);
        let again =
            SurfaceBuilt::of_plan(&now.shown, &shown_boxes, &plan, Some(1), BTreeMap::new());
        assert_eq!((again.keys.len(), again.dropped.len()), (13, 0));
        assert!(!needs_rebuild(&again, &now));
    }

    /// `start..end` (a lone range literal in an array reads as a mistake to clippy).
    fn range(start: usize, end: usize) -> Range<usize> {
        Range { start, end }
    }

    #[test]
    fn dirty_mask_slices_of_a_stroke() {
        let ct = seed();
        let plan = plan_masks(
            &ct,
            &[b([10, 10, 5], [12, 12, 5])],
            &[0],
            MASK_BUDGET_TEXELS,
            2048,
        );
        // f_k = 1 from slice 0.
        assert_eq!(dirty_mask_slices(&plan, 0, &[30]), [range(30, 31)]);
        assert_eq!(
            dirty_mask_slices(&plan, 0, &[31, 30, 30, 40, 32, 63, 64]),
            [30..33, 40..41, 63..64]
        );
        assert!(dirty_mask_slices(&plan, 1, &[30]).is_empty());
        // f_k = 2 from slice 1: slice 30 is the block 14 (slices 29–30).
        let mut reduced = plan.clone();
        let bounds = IndexBox {
            lo: [0, 0, 3],
            hi: [255, 255, 60],
        };
        reduced.textures[0].grid =
            oxideviewer_core::vrt::mask::MaskGrid::new(&ct, &bounds, [1, 1, 2]);
        assert_eq!(reduced.textures[0].grid.start[2], 1);
        assert_eq!(dirty_mask_slices(&reduced, 0, &[30]), [range(14, 15)]);
        assert_eq!(
            dirty_mask_slices(&reduced, 0, &[29, 30, 31, 0]),
            [range(14, 16)]
        );
    }

    #[test]
    fn reduced_text_names_the_grid() {
        set_lang(Lang::Fr);
        let names = vec!["Corps".to_string(), "GTV".to_string()];
        let body = plan_masks(
            &chest(),
            &[
                b([0, 0, 0], [511, 511, 299]),
                b([200, 200, 100], [230, 230, 110]),
            ],
            &[],
            MASK_BUDGET_TEXELS,
            2048,
        );
        assert_eq!(body.textures[0].grid.factors, [4, 4, 1]);
        assert_eq!(body.textures[1].grid.factors, [1, 1, 1]);
        assert_eq!(
            reduced_surfaces_text(&body, &names).as_deref(),
            Some("Surfaces réduites : Corps en voxels de 2.8 × 2.8 × 2.5 mm")
        );
        set_lang(Lang::En);
        assert_eq!(
            reduced_surfaces_text(&body, &names).as_deref(),
            Some("Reduced surfaces: Corps in voxels of 2.8 × 2.8 × 2.5 mm")
        );
        set_lang(Lang::Fr);
        // Two reduced textures, the second of two objects.
        let mut two = body.clone();
        two.textures[1].grid.factors = [2, 2, 1];
        two.textures[1].grid.spacing = [1.4, 1.4, 2.5];
        two.textures[1].objects = vec![1, 0];
        assert_eq!(
            reduced_surfaces_text(&two, &names).as_deref(),
            Some(
                "Surfaces réduites : Corps en voxels de 2.8 × 2.8 × 2.5 mm ; \
                 GTV, Corps en voxels de 1.4 × 1.4 × 2.5 mm"
            )
        );
        // The seed: every grid native.
        let seed_plan = plan_masks(
            &seed(),
            &[
                b([18, 18, 0], [238, 238, 63]),
                b([98, 98, 18], [158, 158, 46]),
            ],
            &[],
            MASK_BUDGET_TEXELS,
            2048,
        );
        assert_eq!(reduced_surfaces_text(&seed_plan, &names), None);
        assert_eq!(reduced_surfaces_text(&MaskPlan::default(), &names), None);
    }

    // -----------------------------------------------------------------------
    // Building and updating the masks
    // -----------------------------------------------------------------------

    /// A small CT: 64 × 64 × 40, 1 mm pixels, 2 mm slices; voxel (c, r, k) at
    /// (−128 + c, −128 + r, 2k).
    fn small() -> NativeGrid {
        axial([64, 64, 40], [1.0, 1.0, 2.0])
    }

    /// Labelmaps of test layers: (id, labels, fractions).
    struct TestLayers(Vec<(u32, Labelmap, Option<Labelmap>)>);

    impl LayerAccess for TestLayers {
        fn with_layer(&self, id: u32, f: &mut dyn FnMut(&Labelmap, Option<&Labelmap>)) {
            if let Some((_, map, fractions)) = self.0.iter().find(|l| l.0 == id) {
                f(map, fractions.as_ref());
            }
        }
    }

    impl TestLayers {
        fn map(&mut self, id: u32) -> &mut Labelmap {
            &mut self.0.iter_mut().find(|l| l.0 == id).unwrap().1
        }
    }

    /// Label `label` on the voxels of slices `slices` within `radius` of column and row
    /// `centre`; returns how many changed.
    fn disc(
        map: &mut Labelmap,
        slices: Range<usize>,
        centre: (usize, usize),
        radius: f64,
        label: u8,
    ) -> usize {
        let mut changed = 0;
        for k in slices {
            for r in 0..map.rows {
                for c in 0..map.cols {
                    let (dc, dr) = (c as f64 - centre.0 as f64, r as f64 - centre.1 as f64);
                    if dc.hypot(dr) <= radius && map.get(c, r, k) != label {
                        map.set(c, r, k, label);
                        changed += 1;
                    }
                }
            }
        }
        changed
    }

    /// A square contour on slice `k` of `small()` covering columns and rows `lo..=hi`.
    fn index_square(k: usize, lo: usize, hi: usize) -> Contour {
        let (x0, x1) = (-128.0 + lo as f64 - 0.5, -128.0 + hi as f64 + 0.5);
        closed(square(2.0 * k as f64, x0, x1))
    }

    /// A ROI of `small_set`: number, name, slices, columns and rows.
    type SmallRoi<'a> = (i32, &'a str, Range<usize>, (usize, usize));

    /// A structure set on `small()`: each ROI a square on its slices.
    fn small_set(rois: &[SmallRoi<'_>]) -> Arc<StructureGeometry> {
        let rt = RtStruct {
            frame_of_reference_uids: vec!["F".into()],
            rois: rois
                .iter()
                .map(|(number, name, slices, (lo, hi))| Roi {
                    number: *number,
                    name: (*name).into(),
                    frame_of_reference_uid: Some("F".into()),
                    color: Some([200, 50, 50]),
                    interpreted_type: Some("ORGAN".into()),
                    contours: slices.clone().map(|k| index_square(k, *lo, *hi)).collect(),
                    ..Roi::default()
                })
                .collect(),
            ..RtStruct::default()
        };
        Arc::new(StructureGeometry::build(
            &rt,
            &GeometryReference {
                frame_of_reference_uid: Some("F".into()),
                normal: Some(v(0.0, 0.0, 1.0)),
                spacing: Some(2.0),
            },
        ))
    }

    fn rt_of(set: &str, roi: i32) -> SurfaceKey {
        SurfaceKey::Structure {
            set: set.into(),
            roi,
        }
    }

    fn structure_source(set: &str, roi: i32, geometry: &Arc<StructureGeometry>) -> SurfaceSource {
        SurfaceSource::Structure {
            key: rt_of(set, roi),
            geometry: geometry.clone(),
        }
    }

    fn segments(layer: u32, numbers: &[u8], edited: bool) -> SurfaceSource {
        SurfaceSource::Segments {
            layer,
            numbers: numbers.to_vec(),
            edited,
        }
    }

    /// The masks of `sources`, built in one step.
    fn build_now(
        native: NativeGrid,
        sources: Vec<SurfaceSource>,
        layers: &dyn LayerAccess,
    ) -> BuiltMasks {
        match SurfaceBuild::new(native, sources, 1, 2048).step(layers, &mut || true) {
            BuildStep::Done(masks) => masks,
            BuildStep::Working { .. } => panic!("one step builds everything"),
        }
    }

    /// The texels of every texture.
    fn texels(masks: &BuiltMasks) -> Vec<Vec<u8>> {
        masks.masks.iter().map(MaskVolume::to_texels).collect()
    }

    /// Layer 1 edited (segments 1 and 2 painted), layer 2 read-only (segment 1), two structures.
    fn mixed() -> (TestLayers, Vec<SurfaceSource>) {
        let mut edited = Labelmap::new(64, 64, 40);
        disc(&mut edited, 10..14, (20, 20), 4.0, 1);
        disc(&mut edited, 25..27, (40, 40), 3.0, 2);
        let mut read = Labelmap::new(64, 64, 40);
        disc(&mut read, 5..30, (32, 32), 10.0, 1);
        let set = small_set(&[(1, "Grand", 2..38, (4, 60)), (2, "Petit", 20..24, (44, 50))]);
        let sources = vec![
            segments(1, &[1, 2], true),
            segments(2, &[1], false),
            structure_source("RT", 1, &set),
            structure_source("RT", 2, &set),
        ];
        (
            TestLayers(vec![(1, edited, None), (2, read, None)]),
            sources,
        )
    }

    #[test]
    fn build_by_steps_equals_one_go() {
        let (layers, sources) = mixed();
        let whole = build_now(small(), sources.clone(), &layers);
        assert_eq!(whole.keys.len(), 5);
        assert_eq!(whole.plan.edited, Some(0));
        assert_eq!(whole.plan.textures[0].grid.attr(), "64x64x40@1,1,1");
        assert!(whole.masks.iter().any(|m| m.to_texels().contains(&255)));
        assert_eq!(
            whole.synced.keys().copied().collect::<Vec<_>>(),
            [1, 2],
            "every layer read is synced"
        );
        // One unit per step.
        let mut build = SurfaceBuild::new(small(), sources, 7, 2048);
        assert_eq!(build.generation(), 7);
        let (mut steps, mut share) = (0, 0.0);
        let stepped = loop {
            match build.step(&layers, &mut || false) {
                BuildStep::Working { done, total } => {
                    assert!(done <= total);
                    let now = done as f64 / total as f64;
                    assert!(now >= share, "the share never goes back: {now} < {share}");
                    share = now;
                    steps += 1;
                }
                BuildStep::Done(masks) => break masks,
            }
        };
        assert!(steps > 100, "{steps} steps");
        assert_eq!(stepped.plan, whole.plan);
        assert_eq!(stepped.keys, whole.keys);
        assert_eq!(stepped.boxes, whole.boxes);
        assert_eq!(texels(&stepped), texels(&whole));
        // Given once.
        assert!(matches!(
            build.step(&layers, &mut || true),
            BuildStep::Working { .. }
        ));
        // Nothing shown: an empty plan at once.
        let empty = build_now(small(), Vec::new(), &layers);
        assert!(empty.plan.textures.is_empty() && empty.masks.is_empty());
    }

    #[test]
    fn stroke_during_a_build_is_caught() {
        let (mut layers, sources) = mixed();
        let mut build = SurfaceBuild::new(small(), sources, 1, 2048);
        // Past the boxes (40 + 40 slices, 2 structures), the plan, the allocation of the
        // edited texture and its slice 30.
        for _ in 0..(80 + 2 + 1 + 1 + 31) {
            assert!(matches!(
                build.step(&layers, &mut || false),
                BuildStep::Working { .. }
            ));
        }
        disc(layers.map(1), 30..31, (10, 50), 3.0, 1);
        let mut built = match build.step(&layers, &mut || true) {
            BuildStep::Done(masks) => masks,
            BuildStep::Working { .. } => panic!("done"),
        };
        let (_, sources) = mixed();
        let fresh = build_now(small(), sources, &layers);
        assert_ne!(
            texels(&built),
            texels(&fresh),
            "slice 30 was read before the stroke"
        );
        // The mark was taken before anything was read: the stroke's slice is newer.
        let map = &layers.0[0].1;
        let slices = map.stamped_since(built.synced[&1]);
        assert!(slices.contains(&30), "{slices:?}");
        let changes = update_layer(&mut built, 1, map, None, &slices).unwrap();
        assert!(changes.contains(&(0, 30..31)), "{changes:?}");
        assert_eq!(texels(&built), texels(&fresh));
    }

    #[test]
    fn update_recomputes_only_touched_slices() {
        let (mut layers, sources) = mixed();
        let mut built = build_now(small(), sources.clone(), &layers);
        let synced = built.synced[&1];
        // Nothing written: nothing to do.
        let map = &layers.0[0].1;
        assert!(map.stamped_since(synced).is_empty());
        // A stroke of segment 1 on slice 30.
        disc(layers.map(1), 30..31, (20, 20), 4.0, 1);
        let map = &layers.0[0].1;
        let slices = map.stamped_since(synced);
        assert_eq!(slices, [30]);
        let changes = update_layer(&mut built, 1, map, None, &slices).unwrap();
        assert_eq!(changes, [(0, range(30, 31))]);
        assert!(built.synced[&1] > synced);
        assert!(map.stamped_since(built.synced[&1]).is_empty());
        assert_eq!(
            texels(&built),
            texels(&build_now(small(), sources.clone(), &layers))
        );
        // An erasure, and a stroke of the read-only layer's texture (a tight grid) within it.
        layers.map(1).set(20, 20, 12, 0);
        disc(layers.map(2), 10..11, (32, 32), 3.0, 0);
        for id in [1, 2] {
            let map = &layers.0.iter().find(|l| l.0 == id).unwrap().1;
            let slices = map.stamped_since(built.synced[&id]);
            assert_eq!(slices.len(), 1);
            assert!(
                !update_layer(&mut built, id, map, None, &slices)
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(
            texels(&built),
            texels(&build_now(small(), sources, &layers))
        );
    }

    #[test]
    fn new_segment_takes_a_free_channel() {
        // Segment 2 shown but not painted when built: no channel.
        let mut map = Labelmap::new(64, 64, 40);
        disc(&mut map, 10..14, (20, 20), 4.0, 1);
        let mut layers = TestLayers(vec![(1, map, None)]);
        let mut built = build_now(small(), vec![segments(1, &[1, 2], true)], &layers);
        assert_eq!(built.plan.textures[0].objects, [0]);
        assert_eq!(built.summary().edited_free, 3);
        assert_eq!(built.summary().empty, [seg_key(1, 2)]);
        // Painted: it enters a free channel, computed on the slices of its stroke.
        disc(layers.map(1), 20..22, (40, 40), 3.0, 2);
        let map = &layers.0[0].1;
        let slices = map.stamped_since(built.synced[&1]);
        let changes = update_layer(&mut built, 1, map, None, &slices).unwrap();
        assert_eq!(changes, [(0, range(20, 22))]);
        assert_eq!(built.plan.textures[0].objects, [0, 1]);
        let summary = built.summary();
        assert_eq!((summary.edited_free, summary.empty.len()), (2, 0));
        assert!(!needs_rebuild(
            &summary,
            &wanted(
                &[seg_key(1, 1), seg_key(1, 2)],
                &[seg_key(1, 1), seg_key(1, 2)],
                Some(1)
            )
        ));
        let fresh = build_now(small(), vec![segments(1, &[1, 2], true)], &layers);
        assert_eq!(fresh.plan, built.plan);
        assert_eq!(texels(&built), texels(&fresh));
        // Segment 3, painted while hidden, shown since: admitted, computed in full.
        disc(layers.map(1), 30..34, (50, 15), 3.0, 3);
        let synced = layers.0[0].1.stamped_since(0);
        assert!(synced.len() > 4);
        built.synced.insert(1, next_stamp());
        admit_segments(&mut built, &[seg_key(1, 3)]);
        admit_segments(&mut built, &[seg_key(1, 3)]);
        assert_eq!(built.keys.len(), 3, "admitted once");
        let map = &layers.0[0].1;
        assert!(map.stamped_since(built.synced[&1]).is_empty());
        let holding = slices_holding(map, &[3]);
        assert_eq!(holding, [30, 31, 32, 33]);
        assert_eq!(
            update_layer(&mut built, 1, map, None, &holding).unwrap(),
            [(0, range(30, 34))]
        );
        let fresh = build_now(small(), vec![segments(1, &[1, 2, 3], true)], &layers);
        assert_eq!(fresh.plan, built.plan);
        assert_eq!(texels(&built), texels(&fresh));
    }

    #[test]
    fn fifth_edited_segment_rebuilds() {
        let mut map = Labelmap::new(64, 64, 40);
        for n in 1..=4u8 {
            disc(&mut map, 5..8, (10 + 10 * usize::from(n), 10), 2.0, n);
        }
        let mut layers = TestLayers(vec![(1, map, None)]);
        let mut built = build_now(small(), vec![segments(1, &[1, 2, 3, 4, 5], true)], &layers);
        assert_eq!(built.summary().edited_free, 0);
        let before = built.clone();
        disc(layers.map(1), 30..31, (50, 50), 2.0, 5);
        let map = &layers.0[0].1;
        let slices = map.stamped_since(built.synced[&1]);
        assert_eq!(
            update_layer(&mut built, 1, map, None, &slices),
            Err(NeedsRebuild)
        );
        // Nothing changed.
        assert_eq!(
            (&built.plan, &built.keys, &built.boxes),
            (&before.plan, &before.keys, &before.boxes)
        );
        assert_eq!(built.synced, before.synced);
        assert!(Arc::ptr_eq(&built.masks, &before.masks));

        // The first stroke of an empty edited layer: no texture yet.
        let mut layers = TestLayers(vec![(1, Labelmap::new(64, 64, 40), None)]);
        let mut built = build_now(small(), vec![segments(1, &[1], true)], &layers);
        assert_eq!(built.plan.edited, None);
        assert_eq!(built.edited_layer, Some(1));
        disc(layers.map(1), 12..13, (30, 30), 3.0, 1);
        let map = &layers.0[0].1;
        let slices = map.stamped_since(built.synced[&1]);
        assert_eq!(
            update_layer(&mut built, 1, map, None, &slices),
            Err(NeedsRebuild)
        );
        // The edited layer without a shown segment is read all the same.
        let none = build_now(
            small(),
            surface_sources(&[], &Shown::default(), Some(1), |_| None),
            &layers,
        );
        assert_eq!((none.edited_layer, none.synced.len()), (Some(1), 1));
    }

    #[test]
    fn outgrown_tight_grid_rebuilds() {
        // Five painted segments: the fifth on a tight grid.
        let mut map = Labelmap::new(64, 64, 40);
        for n in 1..=5u8 {
            disc(&mut map, 5..8, (10 * usize::from(n), 10), 2.0, n);
        }
        let mut layers = TestLayers(vec![(1, map, None)]);
        let mut built = build_now(small(), vec![segments(1, &[1, 2, 3, 4, 5], true)], &layers);
        assert_eq!(built.summary().edited_free, 0);
        let (t, _) = built.place(4).unwrap();
        assert_ne!(Some(t), built.plan.edited);
        let room = built.plan.textures[t].grid.room();
        // Within its room: an update; out of it: a build.
        layers.map(1).set(room.hi[0], room.hi[1], room.hi[2], 5);
        let slices = layers.0[0].1.stamped_since(built.synced[&1]);
        assert!(update_layer(&mut built, 1, &layers.0[0].1, None, &slices).is_ok());
        layers.map(1).set(room.hi[0], room.hi[1], room.hi[2] + 1, 5);
        let slices = layers.0[0].1.stamped_since(built.synced[&1]);
        assert_eq!(
            update_layer(&mut built, 1, &layers.0[0].1, None, &slices),
            Err(NeedsRebuild)
        );
        // A segment the plan left out (no channel) is never drawn: no build for it.
        let keys: Vec<SurfaceKey> = (1..=17).map(|n| seg_key(2, n)).collect();
        let mut many = Labelmap::new(64, 64, 40);
        for n in 1..=17u8 {
            disc(
                &mut many,
                usize::from(n)..usize::from(n) + 1,
                (32, 32),
                2.0,
                n,
            );
        }
        let mut read = TestLayers(vec![(2, many, None)]);
        let numbers: Vec<u8> = (1..=17).collect();
        let mut all = build_now(small(), vec![segments(2, &numbers, false)], &read);
        assert_eq!(all.plan.dropped, 1);
        let left_out = all.summary().dropped;
        assert_eq!(left_out.len(), 1);
        assert!(keys.contains(&left_out[0]));
        let SurfaceKey::Segment { number, .. } = left_out[0] else {
            unreachable!()
        };
        read.map(2).set(1, 1, 30, number);
        let slices = read.0[0].1.stamped_since(all.synced[&2]);
        assert_eq!(
            update_layer(&mut all, 2, &read.0[0].1, None, &slices),
            Ok(Vec::new())
        );
    }

    // The store, driven by hand (natively no animation frame runs it).

    /// Runs `store` from time `now` until it wants no more frames, 200 ms apart (past the
    /// calm); returns the time reached.
    fn settle(store: &SurfaceStore, mut now: f64) -> f64 {
        for _ in 0..100 {
            if !store.run(now, &mut || true) {
                return now;
            }
            now += 200.0;
        }
        panic!("the store never settles");
    }

    /// The request of the layers `layers` (`edited` the edited one) and the sets `sets` on
    /// `small()`.
    fn request(
        layers: &[SegmentationState],
        edited: Option<u32>,
        sets: &[(&str, Arc<StructureGeometry>)],
    ) -> SurfaceRequest {
        let native = small();
        let mut candidates = Vec::new();
        let mut generations = BTreeMap::new();
        for seg in layers {
            generations.insert(seg.id(), seg.map_generation());
            let iso = layer_iso(seg.is_fractional(), &seg.fraction_display().get_untracked());
            candidates.extend(segment_candidates(
                seg.id(),
                &seg.name().get_untracked(),
                &seg.segments().get_untracked(),
                seg.shown().get_untracked(),
                Some(seg.id()) == edited,
                iso,
            ));
        }
        for (sop, geometry) in sets {
            candidates.extend(structure_candidates(
                sop,
                "RT",
                geometry,
                &BTreeSet::new(),
                &native,
            ));
        }
        let sets: Vec<(String, Arc<StructureGeometry>)> = sets
            .iter()
            .map(|(s, g)| (s.to_string(), g.clone()))
            .collect();
        SurfaceRequest::of(
            candidates,
            edited,
            generations,
            |sop| sets.iter().find(|(s, _)| s == sop).map(|(_, g)| g.clone()),
            native,
            layers.to_vec(),
        )
    }

    /// A stroke of segment `label` of `seg` on slices `slices`.
    fn stroke(seg: &SegmentationState, slices: Range<usize>, centre: (usize, usize), label: u8) {
        seg.begin_stroke(slices.start);
        seg.edit(|map| disc(map, slices.clone(), centre, 3.0, label));
        seg.end_stroke();
    }

    /// The masks of `state` as a fresh build of `sources` makes them.
    fn fresh_texels(sources: Vec<SurfaceSource>, layers: &[SegmentationState]) -> Vec<Vec<u8>> {
        texels(&build_now(small(), sources, &layers.to_vec()))
    }

    fn scene_texels(scene: &SurfaceSceneState) -> Vec<Vec<u8>> {
        scene.masks.iter().map(MaskVolume::to_texels).collect()
    }

    #[test]
    fn scene_draws_its_shown_objects() {
        let mut many = vec![structure(1, true, true)];
        many.extend((2..=18).map(|n| structure(n, false, true)));
        many.push(structure(19, false, false));
        let shown = choose_shown(&many);
        let mut scene = SurfaceSceneState::empty(many.clone());
        scene.left_out = left_out(&many, &shown, &[]);
        assert!(scene.draws(&rt_key(2)));
        // Left out, hidden, gone: not drawn.
        assert!(!scene.draws(&rt_key(1)));
        assert!(!scene.draws(&rt_key(19)));
        assert!(!scene.draws(&rt_key(40)));
    }

    #[test]
    fn pending_until_the_masks_follow() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        let layers = [seg.clone()];
        let pending = |store: &SurfaceStore| store.state("ct").unwrap().pending;
        // Nothing built yet: pending from the start, through the calm, until the build.
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert!(pending(&store));
        store.run(0.0, &mut || true);
        assert!(pending(&store));
        assert_eq!(store.state("ct").unwrap().building, None);
        let now = settle(&store, 200.0);
        assert!(!pending(&store));
        // A structure set loaded: pending at once, during the calm before its build too.
        let set = small_set(&[(1, "Grand", 2..38, (4, 60))]);
        store.ensure(
            "ct",
            request(&layers, Some(seg.id()), &[("RT", set.clone())]),
        );
        let scene = store.state("ct").unwrap();
        assert!(scene.pending && scene.building.is_none());
        store.run(now, &mut || true);
        assert!(pending(&store));
        let now = settle(&store, now + 200.0);
        let built = store.state("ct").unwrap();
        assert!(!built.pending);
        assert_eq!(built.builds, 2);
        // A stroke over: pending as soon as the request says so, until the next frame
        // updates the masks (no build).
        stroke(&seg, 30..31, (40, 40), 1);
        store.ensure(
            "ct",
            request(&layers, Some(seg.id()), &[("RT", set.clone())]),
        );
        assert!(pending(&store));
        settle(&store, now);
        let updated = store.state("ct").unwrap();
        assert!(!updated.pending);
        assert_eq!((updated.builds, updated.version), (2, built.version + 1));
        // An eye closed on a built object: uniforms only, never pending.
        let mut closed = request(&layers, Some(seg.id()), &[("RT", set.clone())]);
        let sets = [("RT".to_owned(), set.clone())];
        for c in &mut closed.candidates {
            if matches!(c.key, SurfaceKey::Structure { roi: 1, .. }) {
                c.visible = false;
            }
        }
        let closed = SurfaceRequest::of(
            closed.candidates,
            Some(seg.id()),
            closed.wanted.generations,
            |sop| sets.iter().find(|(s, _)| s == sop).map(|(_, g)| g.clone()),
            small(),
            layers.to_vec(),
        );
        store.ensure("ct", closed);
        assert!(!pending(&store));
    }

    #[test]
    fn store_counts_builds_and_versions() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        let layers = [seg.clone()];
        let set = small_set(&[(1, "Grand", 2..38, (4, 60))]);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let first = store.state("ct").unwrap();
        assert_eq!((first.builds, first.version, first.masks.len()), (0, 0, 0));
        // The first build waits for calm, then runs.
        assert!(store.run(0.0, &mut || true));
        assert_eq!(store.state("ct").unwrap().builds, 0);
        let now = settle(&store, 200.0);
        let built = store.state("ct").unwrap();
        assert_eq!((built.builds, built.version), (1, 1));
        assert_eq!(built.plan.grids_attr(), "64x64x40@1,1,1");
        assert_eq!(built.building, None);
        // During a stroke: nothing; at its end, an update at once.
        seg.begin_stroke(30);
        seg.edit(|map| disc(map, 30..31, (40, 40), 3.0, 1));
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert!(!store.run(now, &mut || true));
        assert_eq!(store.state("ct").unwrap().version, 1);
        seg.end_stroke();
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert!(!store.run(now + 1.0, &mut || true), "no build follows");
        let updated = store.state("ct").unwrap();
        assert_eq!((updated.builds, updated.version), (1, 2));
        assert_eq!(updated.changes, [(2, 0, range(30, 31))]);
        assert_eq!(updated.changes_since(1), Some(vec![(0, range(30, 31))]));
        assert_eq!(updated.changes_since(2), Some(Vec::new()));
        assert_eq!(
            updated.changes_since(0),
            None,
            "behind the build: everything"
        );
        assert_eq!(
            scene_texels(&updated),
            fresh_texels(vec![segments(seg.id(), &[1], true)], &layers)
        );
        // Undo: another update.
        seg.undo();
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        store.run(now + 2.0, &mut || true);
        let undone = store.state("ct").unwrap();
        assert_eq!((undone.builds, undone.version), (1, 3));
        assert_eq!(scene_texels(&undone), scene_texels(&built));
        // An eye closed: the candidates at once, never a build.
        seg.update_segment(1, |s| s.visible = false);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert!(!store.state("ct").unwrap().candidates[0].visible);
        settle(&store, now + 3.0);
        assert_eq!(store.state("ct").unwrap().builds, 1);
        seg.update_segment(1, |s| s.visible = true);
        // A structure set loaded: a build after the calm.
        store.ensure(
            "ct",
            request(&layers, Some(seg.id()), &[("RT", set.clone())]),
        );
        assert!(store.run(now + 10.0, &mut || true));
        assert!(store.run(now + 100.0, &mut || true), "still calm");
        assert_eq!(store.state("ct").unwrap().builds, 1);
        settle(&store, now + 200.0);
        let rebuilt = store.state("ct").unwrap();
        assert_eq!((rebuilt.builds, rebuilt.version), (2, 4));
        assert!(rebuilt.changes.is_empty());
        assert_eq!(rebuilt.keys, [seg_key(seg.id(), 1), rt_of("RT", 1)]);
    }

    #[test]
    fn changes_are_bounded_by_whole_versions() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let mut now = settle(&store, 0.0);
        let built = store.state("ct").unwrap().version;
        // Strokes of two disjoint slices each: two changes per version.
        for n in 0..(MAX_CHANGES / 2 + 3) {
            let k = n % 10;
            seg.begin_stroke(k);
            seg.edit(|map| {
                let label = if map.get(5, 5, k) == 0 { 1 } else { 0 };
                map.set(5, 5, k, label);
                map.set(5, 5, k + 20, label);
                2
            });
            seg.end_stroke();
            store.ensure("ct", request(&layers, Some(seg.id()), &[]));
            now += 1.0;
            store.run(now, &mut || true);
        }
        let scene = store.state("ct").unwrap();
        assert_eq!(scene.version, built + (MAX_CHANGES / 2 + 3) as u64);
        assert!(scene.changes.len() <= MAX_CHANGES);
        let first = scene.changes[0].0;
        assert_eq!(scene.changes.iter().filter(|c| c.0 == first).count(), 2);
        assert_eq!(scene.changes_since(built), None, "too far behind");
        assert_eq!(
            scene.changes_since(first - 1).map(|c| c.len()),
            Some(scene.changes.len())
        );
        assert_eq!(
            scene.changes_since(scene.version - 1).map(|c| c.len()),
            Some(2)
        );
        assert_eq!(scene.builds, 1);
    }

    #[test]
    fn stale_generation_is_dropped() {
        let store = SurfaceStore::new();
        let a = small_set(&[(1, "A", 2..38, (4, 60))]);
        let b = small_set(&[(1, "B", 10..12, (20, 30))]);
        store.ensure("ct", request(&[], None, &[("A", a)]));
        store.run(0.0, &mut || false);
        // The build of A starts, one unit at a time…
        assert!(store.run(200.0, &mut || false));
        assert!(store.state("ct").unwrap().building.is_some());
        // … and B supersedes it before it ends: A is never published.
        store.ensure("ct", request(&[], None, &[("B", b.clone())]));
        assert!(store.run(201.0, &mut || false));
        let waiting = store.state("ct").unwrap();
        assert_eq!((waiting.building, waiting.builds), (None, 0));
        settle(&store, 400.0);
        let built = store.state("ct").unwrap();
        assert_eq!((built.builds, built.version), (1, 1));
        assert_eq!(built.keys, [rt_of("B", 1)]);
        assert_eq!(
            scene_texels(&built),
            fresh_texels(vec![structure_source("B", 1, &b)], &[])
        );
    }

    #[test]
    fn replaced_labelmap_rebuilds() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let now = settle(&store, 0.0);
        let before = store.state("ct").unwrap();
        // A SEG loaded into the edited layer: a new labelmap, its stamps say nothing.
        let mut map = Labelmap::new(64, 64, 40);
        disc(&mut map, 25..30, (40, 40), 5.0, 1);
        seg.replace(map, vec![Segment::new(1)]);
        let built = BuiltMasks {
            generations: BTreeMap::from([(seg.id(), seg.map_generation() - 1)]),
            ..build_now(
                small(),
                vec![segments(seg.id(), &[1], true)],
                &layers.to_vec(),
            )
        };
        let mut wanted = request(&layers, Some(seg.id()), &[]).wanted;
        assert!(!needs_rebuild(&built.summary(), &{
            let mut same = wanted.clone();
            same.generations = built.generations.clone();
            same
        }));
        wanted.generations.insert(seg.id(), seg.map_generation());
        assert!(needs_rebuild(&built.summary(), &wanted));
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        settle(&store, now + 1.0);
        let after = store.state("ct").unwrap();
        assert_eq!(after.builds, before.builds + 1);
        assert_eq!(
            scene_texels(&after),
            fresh_texels(vec![segments(seg.id(), &[1], true)], &layers)
        );
        assert_ne!(scene_texels(&after), scene_texels(&before));
    }

    #[test]
    fn fractional_layer_edited_rebuilds() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        let mut map = Labelmap::new(64, 64, 40);
        disc(&mut map, 10..14, (20, 20), 5.0, 1);
        let mut fractions = Labelmap::new(64, 64, 40);
        disc(&mut fractions, 10..14, (20, 20), 5.0, 200);
        seg.replace_with_fractions(map, vec![Segment::new(1)], Some(fractions));
        assert!(seg.is_fractional());
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let now = settle(&store, 0.0);
        let texel = |scene: &SurfaceSceneState| {
            let grid = scene.masks[0].grid;
            scene.masks[0].slice_texels(12)[(20 * grid.dims[0] + 20) * 4]
        };
        let fractional = store.state("ct").unwrap();
        assert_eq!((fractional.builds, texel(&fractional)), (1, 200));
        assert!(fractional.candidates[0].fractional_iso.is_some());
        // The first step of a stroke makes the layer binary: no build during the stroke…
        let generation = seg.map_generation();
        seg.begin_stroke(30);
        seg.edit(|map| disc(map, 30..31, (40, 40), 3.0, 1));
        assert_eq!(seg.map_generation(), generation + 1);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        for t in 1..10 {
            assert!(!store.run(now + 200.0 * f64::from(t), &mut || true));
        }
        assert_eq!(store.state("ct").unwrap().builds, 1);
        // … and one after it: every voxel in or out.
        seg.end_stroke();
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert!(store.run(now + 2001.0, &mut || true), "a build is due");
        assert_eq!(
            store.state("ct").unwrap().version,
            1,
            "never an update of it"
        );
        settle(&store, now + 2001.0);
        let binary = store.state("ct").unwrap();
        assert_eq!((binary.builds, texel(&binary)), (2, 255));
        assert_eq!(
            scene_texels(&binary),
            fresh_texels(vec![segments(seg.id(), &[1], true)], &layers)
        );
    }

    #[test]
    fn set_instance_replaced_rebuilds() {
        let store = SurfaceStore::new();
        let old = small_set(&[(1, "GTV", 5..15, (10, 30)), (2, "Moelle", 20..30, (40, 50))]);
        let new = small_set(&[(1, "GTV", 6..16, (12, 32)), (3, "Coeur", 20..25, (30, 40))]);
        store.ensure("ct", request(&[], None, &[("SOP1", old.clone())]));
        let now = settle(&store, 0.0);
        let first = store.state("ct").unwrap();
        assert_eq!(first.keys, [rt_of("SOP1", 1), rt_of("SOP1", 2)]);
        // The instance selector: same series, another SOP.
        let replaced = request(&[], None, &[("SOP2", new.clone())]);
        let built = BuiltMasks {
            generations: BTreeMap::new(),
            ..build_now(
                small(),
                vec![
                    structure_source("SOP1", 1, &old),
                    structure_source("SOP1", 2, &old),
                ],
                &TestLayers(Vec::new()),
            )
        };
        assert!(needs_rebuild(&built.summary(), &replaced.wanted));
        store.ensure("ct", replaced);
        settle(&store, now + 1.0);
        let second = store.state("ct").unwrap();
        assert_eq!(second.builds, 2);
        let mut keys = second.keys.clone();
        keys.sort();
        assert_eq!(keys, [rt_of("SOP2", 1), rt_of("SOP2", 3)]);
        assert_eq!(
            scene_texels(&second),
            fresh_texels(
                vec![
                    structure_source("SOP2", 1, &new),
                    structure_source("SOP2", 3, &new)
                ],
                &[]
            )
        );
    }

    #[test]
    fn store_retain_frees_others() {
        let store = SurfaceStore::new();
        let set = small_set(&[(1, "GTV", 5..15, (10, 30))]);
        store.ensure("a", request(&[], None, &[("RT", set.clone())]));
        store.ensure("b", request(&[], None, &[("RT", set)]));
        settle(&store, 0.0);
        let held = Arc::downgrade(&store.state("b").unwrap().masks);
        assert!(held.upgrade().is_some());
        assert_eq!(store.entries(), 2);
        store.retain(&["a".to_string()]);
        assert_eq!(store.entries(), 1);
        assert!(store.state("b").is_none());
        assert!(held.upgrade().is_none(), "the masks of b are freed");
        assert_eq!(store.state("a").unwrap().builds, 1);
        // Shown again: built again.
        store.retain(&[]);
        assert!(store.state("a").is_none());
        assert_eq!(store.entries(), 0);
    }

    #[test]
    fn entering_segments_need_no_build() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let now = settle(&store, 0.0);
        // A new segment, empty: admitted as is.
        seg.add_segment();
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        settle(&store, now + 1.0);
        let added = store.state("ct").unwrap();
        assert_eq!((added.builds, added.version), (1, 1));
        assert_eq!(added.keys, [seg_key(seg.id(), 1), seg_key(seg.id(), 2)]);
        // Painted, then hidden, the masks built again without it, then shown: in full.
        stroke(&seg, 20..24, (40, 40), 2);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        settle(&store, now + 2.0);
        assert_eq!(store.state("ct").unwrap().version, 2);
        seg.update_segment(2, |s| s.visible = false);
        let set = small_set(&[(1, "GTV", 5..15, (40, 50))]);
        store.ensure(
            "ct",
            request(&layers, Some(seg.id()), &[("RT", set.clone())]),
        );
        settle(&store, now + 3.0);
        let without = store.state("ct").unwrap();
        assert_eq!(without.builds, 2);
        assert!(!without.keys.contains(&seg_key(seg.id(), 2)));
        seg.update_segment(2, |s| s.visible = true);
        store.ensure(
            "ct",
            request(&layers, Some(seg.id()), &[("RT", set.clone())]),
        );
        settle(&store, now + 1000.0);
        let shown = store.state("ct").unwrap();
        assert_eq!(shown.builds, 2, "no build");
        assert_eq!(shown.version, without.version + 1);
        assert_eq!(
            scene_texels(&shown),
            fresh_texels(
                vec![
                    segments(seg.id(), &[1, 2], true),
                    structure_source("RT", 1, &set)
                ],
                &layers
            )
        );
    }

    /// Native labelmap slices read by the updates so far on this thread.
    fn update_reads() -> usize {
        UPDATE_READS.with(Cell::get)
    }

    #[test]
    fn waiting_frames_scan_no_labelmap() {
        // 17 painted segments of the edited layer: 16 shown (4 in its texture, no channel
        // left, 12 on tight grids), the 17th left out.
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        for n in 1..=17u8 {
            if n > 1 {
                seg.add_segment();
            }
            let k = 2 * usize::from(n);
            stroke(&seg, k..k + 1, (8 + 2 * usize::from(n), 32), n);
        }
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let now = settle(&store, 0.0);
        let built = store.state("ct").unwrap();
        assert_eq!((built.builds, built.keys.len()), (1, 16));
        assert!(!built.keys.contains(&seg_key(seg.id(), 17)));
        let edited = &built.plan.textures[built.plan.edited.unwrap()];
        assert_eq!((edited.objects.len(), built.plan.dropped), (4, 0));
        // Segment 1 hidden: the 17th is shown, painted, without a channel to enter.
        seg.update_segment(1, |s| s.visible = false);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let reads = update_reads();
        let mut frames = 0;
        // The calm, then the build a unit per frame: no labelmap scanned for it on top.
        for t in [1.0, 50.0, 100.0] {
            assert!(store.run(now + t, &mut || false));
            frames += 1;
        }
        let mut t = now + 200.0;
        while store.run(t, &mut || false) {
            assert_eq!(update_reads(), reads, "frame {frames}");
            t += 1.0;
            frames += 1;
            assert!(frames < 1000, "the build never ends");
        }
        assert!(frames > 50, "{frames} frames");
        assert_eq!(update_reads(), reads);
        let rebuilt = store.state("ct").unwrap();
        assert_eq!(rebuilt.builds, 2);
        assert!(rebuilt.keys.contains(&seg_key(seg.id(), 17)));
        assert_eq!(
            scene_texels(&rebuilt),
            fresh_texels(
                vec![segments(seg.id(), &(2..=17).collect::<Vec<u8>>(), true)],
                &layers
            )
        );
    }

    #[test]
    fn update_copies_only_its_slices() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        let layers = [seg.clone()];
        let set = small_set(&[(1, "Grand", 2..38, (4, 60))]);
        let sets = [("RT", set.clone())];
        store.ensure("ct", request(&layers, Some(seg.id()), &sets));
        let now = settle(&store, 0.0);
        // A cell holds the version it uploaded.
        let held = store.state("ct").unwrap();
        let texels_held = scene_texels(&held);
        assert_eq!(held.masks.len(), 2);
        stroke(&seg, 30..31, (40, 40), 1);
        store.ensure("ct", request(&layers, Some(seg.id()), &sets));
        assert!(!store.run(now + 1.0, &mut || true));
        let updated = store.state("ct").unwrap();
        assert_eq!(updated.changes, [(updated.version, 0, range(30, 31))]);
        // Only the slice the stroke changed is copied; the cell's version is left as it was.
        for (t, (new, old)) in updated.masks.iter().zip(held.masks.iter()).enumerate() {
            for k in 0..new.grid.dims[2] {
                let touched = (t, k) == (0, 30);
                assert_eq!(new.shares_slice(old, k), !touched, "texture {t}, slice {k}");
            }
        }
        assert_eq!(scene_texels(&held), texels_held);
        assert_eq!(
            scene_texels(&updated),
            fresh_texels(
                vec![
                    segments(seg.id(), &[1], true),
                    structure_source("RT", 1, &set)
                ],
                &layers
            )
        );
    }

    #[test]
    fn removed_segment_rebuilds_without_an_update() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        seg.add_segment();
        stroke(&seg, 20..24, (40, 40), 2);
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let now = settle(&store, 0.0);
        let before = store.state("ct").unwrap();
        assert_eq!(before.keys, [seg_key(seg.id(), 1), seg_key(seg.id(), 2)]);
        // Its pixels cleared (every slice stamped), its channel freed: the build does it all.
        let reads = update_reads();
        seg.remove_segment(2);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert!(store.run(now + 1.0, &mut || true), "a build is due");
        let waiting = store.state("ct").unwrap();
        assert_eq!(
            (waiting.builds, waiting.version),
            (before.builds, before.version),
            "no update before the build"
        );
        settle(&store, now + 2.0);
        assert_eq!(update_reads(), reads);
        let after = store.state("ct").unwrap();
        assert_eq!(
            (after.builds, after.version),
            (before.builds + 1, before.version + 1)
        );
        assert_eq!(after.keys, [seg_key(seg.id(), 1)]);
        assert_eq!(
            scene_texels(&after),
            fresh_texels(vec![segments(seg.id(), &[1], true)], &layers)
        );
    }

    #[test]
    fn interpolation_and_mpr_stroke_update() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..11, (20, 20), 1);
        stroke(&seg, 20..21, (20, 20), 1);
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let mut now = settle(&store, 0.0);
        let fresh = || fresh_texels(vec![segments(seg.id(), &[1], true)], &layers);
        // An interpolation between slices 10 and 20: their nine slices between, no build.
        assert_eq!(seg.interpolate((1.0, 1.0)), Ok(9));
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        now += 1.0;
        assert!(!store.run(now, &mut || true), "no build follows");
        let interpolated = store.state("ct").unwrap();
        assert_eq!((interpolated.builds, interpolated.version), (1, 2));
        assert_eq!(interpolated.changes, [(2, 0, range(11, 20))]);
        assert_eq!(scene_texels(&interpolated), fresh());
        // A stroke in an MPR plane: voxels of slices 5 and 25, nothing until it is over.
        seg.begin_voxel_stroke();
        seg.edit_voxels(|map| {
            [5, 25]
                .into_iter()
                .map(|slice| {
                    map.set(30, 30, slice, 1);
                    VoxelChange {
                        col: 30,
                        row: 30,
                        slice,
                        before: 0,
                        after: 1,
                    }
                })
                .collect()
        });
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        now += 1.0;
        assert!(!store.run(now, &mut || true));
        assert_eq!(store.state("ct").unwrap().version, 2);
        seg.end_voxel_stroke();
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        now += 1.0;
        assert!(!store.run(now, &mut || true), "no build follows");
        let mpr = store.state("ct").unwrap();
        assert_eq!((mpr.builds, mpr.version), (1, 3));
        assert_eq!(
            mpr.changes_since(2),
            Some(vec![(0, range(5, 6)), (0, range(25, 26))])
        );
        assert_eq!(scene_texels(&mpr), fresh());
    }

    #[test]
    fn edited_layer_switched_and_layers_added_or_removed() {
        let store = SurfaceStore::new();
        let a = SegmentationState::named("A", 64, 64, 40);
        stroke(&a, 10..12, (20, 20), 1);
        let b = SegmentationState::named("B", 64, 64, 40);
        stroke(&b, 20..22, (40, 40), 1);
        let (ka, kb) = (seg_key(a.id(), 1), seg_key(b.id(), 1));
        let only_a = [a.clone()];
        store.ensure("ct", request(&only_a, Some(a.id()), &[]));
        let mut now = settle(&store, 0.0);
        assert_eq!(store.state("ct").unwrap().keys, std::slice::from_ref(&ka));
        // A layer added (a SEG loaded, painted): built again with it.
        let both = [a.clone(), b.clone()];
        store.ensure("ct", request(&both, Some(a.id()), &[]));
        now = settle(&store, now + 1.0);
        let added = store.state("ct").unwrap();
        assert_eq!(
            (added.builds, added.keys.clone()),
            (2, vec![ka.clone(), kb.clone()])
        );
        let edited = |scene: &SurfaceSceneState| {
            let texture = &scene.plan.textures[scene.plan.edited.unwrap()];
            (texture.grid.attr(), scene.keys[texture.objects[0]].clone())
        };
        assert_eq!(edited(&added), ("64x64x40@1,1,1".into(), ka.clone()));
        assert_eq!(
            scene_texels(&added),
            fresh_texels(
                vec![segments(a.id(), &[1], true), segments(b.id(), &[1], false)],
                &both
            )
        );
        // The other layer edited: its texture is now the whole CT.
        store.ensure("ct", request(&both, Some(b.id()), &[]));
        now = settle(&store, now + 1.0);
        let switched = store.state("ct").unwrap();
        assert_eq!(switched.builds, 3);
        assert_eq!(edited(&switched), ("64x64x40@1,1,1".into(), kb.clone()));
        assert_eq!(
            scene_texels(&switched),
            fresh_texels(
                vec![segments(a.id(), &[1], false), segments(b.id(), &[1], true)],
                &both
            )
        );
        // ... and its strokes are updates.
        stroke(&b, 30..31, (40, 40), 1);
        store.ensure("ct", request(&both, Some(b.id()), &[]));
        now = settle(&store, now + 1.0);
        let stroked = store.state("ct").unwrap();
        assert_eq!((stroked.builds, stroked.version), (3, switched.version + 1));
        // A layer removed: its channel freed by a build.
        let only_b = [b.clone()];
        store.ensure("ct", request(&only_b, Some(b.id()), &[]));
        settle(&store, now + 1.0);
        let removed = store.state("ct").unwrap();
        assert_eq!((removed.builds, removed.keys.clone()), (4, vec![kb]));
        assert_eq!(
            scene_texels(&removed),
            fresh_texels(vec![segments(b.id(), &[1], true)], &only_b)
        );
    }

    #[test]
    fn stroke_during_the_first_build() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert!(store.run(0.0, &mut || false));
        // The boxes (40 slices), the plan, the allocation and 18 slices of coverage.
        for t in 0..60 {
            assert!(store.run(200.0 + f64::from(t), &mut || false));
        }
        let building = store.state("ct").unwrap();
        assert!(building.building.is_some() && building.builds == 0);
        // A stroke on a slice already read, over before the build ends.
        stroke(&seg, 5..6, (40, 40), 1);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        settle(&store, 300.0);
        let built = store.state("ct").unwrap();
        assert_eq!((built.builds, built.version), (1, 2), "built, then updated");
        assert_eq!(built.changes, [(2, 0, range(5, 6))]);
        assert_eq!(
            scene_texels(&built),
            fresh_texels(vec![segments(seg.id(), &[1], true)], &layers)
        );
    }

    #[test]
    fn fractional_iso_kept_until_rebuilt() {
        let store = SurfaceStore::new();
        let seg = SegmentationState::new(64, 64, 40);
        let fractional = |seg: &SegmentationState| {
            let mut map = Labelmap::new(64, 64, 40);
            disc(&mut map, 10..14, (20, 20), 5.0, 1);
            let mut fractions = Labelmap::new(64, 64, 40);
            disc(&mut fractions, 10..14, (20, 20), 5.0, 200);
            seg.replace_with_fractions(map, vec![Segment::new(1)], Some(fractions));
        };
        fractional(&seg);
        let quarter = FractionDisplay::default().with_window(0.25, 1.0);
        seg.fraction_display().set(quarter);
        let layers = [seg.clone()];
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let now = settle(&store, 0.0);
        let state = VrtState::new("ct", oxideviewer_core::vrt::Modality3d::Ct);
        let iso = |scene: &SurfaceSceneState| {
            let objects = surface_objects(&scene.candidates, &scene.keys, &scene.plan, &state);
            (scene.candidates[0].fractional_iso, objects[0].iso)
        };
        let window = 63.5 / 255.0;
        assert_eq!(iso(&store.state("ct").unwrap()), (Some(window), window));
        // The window: uniforms only.
        seg.fraction_display().set(FractionDisplay::default());
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert_eq!(iso(&store.state("ct").unwrap()), (Some(0.5), 0.5));
        seg.fraction_display().set(quarter);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        // The first step of a stroke makes the layer binary; its masks still hold fractions.
        seg.begin_stroke(30);
        seg.edit(|map| disc(map, 30..31, (40, 40), 3.0, 1));
        assert!(!seg.is_fractional());
        let during = request(&layers, Some(seg.id()), &[]);
        assert_eq!(during.candidates[0].fractional_iso, None, "the tab");
        store.ensure("ct", during);
        for t in 1..5 {
            store.run(now + 200.0 * f64::from(t), &mut || true);
            assert_eq!(iso(&store.state("ct").unwrap()), (Some(window), window));
        }
        // Built again after it: binary.
        seg.end_stroke();
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        let now = settle(&store, now + 1001.0);
        let binary = store.state("ct").unwrap();
        assert_eq!(binary.builds, 2);
        assert_eq!(iso(&binary), (None, BINARY_ISO));
        // Fractions loaded again (the window reset, set again): binary masks keep the binary
        // level until built again.
        fractional(&seg);
        seg.fraction_display().set(quarter);
        store.ensure("ct", request(&layers, Some(seg.id()), &[]));
        assert_eq!(iso(&store.state("ct").unwrap()), (None, BINARY_ISO));
        settle(&store, now + 1.0);
        let again = store.state("ct").unwrap();
        assert_eq!(again.builds, 3);
        assert_eq!(iso(&again), (Some(window), window));
    }

    #[test]
    fn sources_of_the_shown_candidates() {
        let set = small_set(&[(1, "GTV", 5..15, (10, 30))]);
        let mut list = segment_candidates(
            4,
            "Haut",
            &[segment(1, true), segment(2, true)],
            true,
            false,
            None,
        );
        list.insert(0, structure(1, false, true));
        list.extend(segment_candidates(
            3,
            "Bas",
            &[segment(1, false)],
            true,
            true,
            None,
        ));
        let shown = choose_shown(&list);
        let sources = surface_sources(&list, &shown, Some(3), |sop| {
            (sop == "RT").then(|| set.clone())
        });
        assert_eq!(
            sources,
            [
                segments(4, &[1, 2], false),
                segments(3, &[], true),
                structure_source("RT", 1, &set),
            ]
        );
        // A set not loaded any more: its structures are left out.
        assert_eq!(
            surface_sources(&list, &shown, None, |_| None),
            [segments(4, &[1, 2], false)]
        );
    }

    #[test]
    fn object_keys_follow_the_objects() {
        let (layers, sources) = mixed();
        let masks = build_now(small(), sources, &layers);
        let objects = object_keys(&masks.keys, &masks.plan);
        let candidates: Vec<SurfaceCandidate> = masks
            .keys
            .iter()
            .map(|key| SurfaceCandidate {
                key: key.clone(),
                name: format!("{key:?}"),
                source: String::new(),
                rgb: [1, 2, 3],
                external: false,
                visible: true,
                edited: false,
                fractional_iso: None,
                oblique_planes: 0,
            })
            .collect();
        let drawn = surface_objects(
            &candidates,
            &masks.keys,
            &masks.plan,
            &VrtState::new("ct", oxideviewer_core::vrt::Modality3d::Ct),
        );
        assert_eq!(objects.len(), drawn.len());
        // Texture by texture, channel by channel: each object's key is the one of its channel.
        for (o, (key, object)) in objects.iter().zip(&drawn).enumerate() {
            let planned = masks.plan.textures[object.texture].objects[object.channel];
            assert_eq!(key.as_ref(), masks.keys.get(planned));
            assert_eq!(hit_key(Hit::Surface(o), &objects), key.clone());
        }
        // Every key once, in plan order.
        let mut seen: Vec<SurfaceKey> = objects.iter().flatten().cloned().collect();
        assert_eq!(seen.len(), masks.keys.len());
        seen.sort();
        let mut all = masks.keys.clone();
        all.sort();
        assert_eq!(seen, all);
        assert_eq!(hit_key(Hit::Ct, &objects), None);
        assert_eq!(hit_key(Hit::Overlay, &objects), None);
        assert_eq!(hit_key(Hit::Surface(99), &objects), None);
        // Names aligned on the keys; an unknown key unnamed.
        let names = key_names(&candidates[1..], &masks.keys);
        assert_eq!(names[0], "");
        assert_eq!(names[1], format!("{:?}", masks.keys[1]));
    }

    #[test]
    fn picked_attrs() {
        let gtv = rt_of("A", 2);
        assert_eq!(hit_attr(Hit::Ct, None, &[]), "ct");
        assert_eq!(hit_attr(Hit::Overlay, None, &[]), "overlay");
        assert_eq!(hit_attr(Hit::Surface(0), Some(&gtv), &["A".into()]), "rt:2");
        assert_eq!(
            hit_attr(Hit::Surface(0), Some(&gtv), &["B".into(), "A".into()]),
            "rt:2:2"
        );
        assert_eq!(
            hit_attr(Hit::Surface(1), Some(&seg_key(3, 1)), &[]),
            "seg:3:1"
        );
        assert_eq!(hit_attr(Hit::Surface(2), None, &[]), "surface");
    }

    #[test]
    fn dropped_text_says_why() {
        set_lang(Lang::Fr);
        assert_eq!(dropped_text(0, 0), None);
        assert_eq!(
            dropped_text(1, 0).as_deref(),
            Some("1 objet non montré en 3D (16 au plus)")
        );
        assert_eq!(
            dropped_text(2, 0).as_deref(),
            Some("2 objets non montrés en 3D (16 au plus)")
        );
        assert_eq!(
            dropped_text(1, 2).as_deref(),
            Some("3 objets non montrés en 3D (16 au plus, dont 4 pour la couche éditée)")
        );
        set_lang(Lang::En);
        assert_eq!(
            dropped_text(2, 0).as_deref(),
            Some("2 objects not shown in 3D (16 at most)")
        );
        set_lang(Lang::Fr);
    }

    #[test]
    fn scene_counts_the_objects_left_out() {
        // 18 closed structures: the 16 first shown, 2 beyond.
        let rois: Vec<(i32, String)> = (1..=18).map(|n| (n, format!("S{n}"))).collect();
        let many: Vec<SmallRoi<'_>> = rois
            .iter()
            .map(|(n, name)| {
                let at = 2 + 3 * (*n as usize - 1);
                (*n, name.as_str(), 5..8, (at, at + 1))
            })
            .collect();
        let set = small_set(&many);
        let store = SurfaceStore::new();
        store.ensure("ct", request(&[], None, &[("RT", set.clone())]));
        settle(&store, 0.0);
        let scene = store.state("ct").unwrap();
        let planned =
            |s: &SurfaceSceneState| object_keys(&s.keys, &s.plan).iter().flatten().count();
        assert_eq!(planned(&scene), MAX_SURFACES);
        assert_eq!((scene.dropped, scene.unplaced), (2, 0));
        let left: Vec<String> = scene.left_out.iter().map(|k| k.attr(&[])).collect();
        assert_eq!(left, ["rt:17", "rt:18"]);
        // 14 of them beside a painted edited layer: 12 channels for them, 2 unplaced.
        let seg = SegmentationState::new(64, 64, 40);
        stroke(&seg, 10..12, (20, 20), 1);
        let layers = [seg.clone()];
        let fourteen = small_set(&many[..14]);
        store.ensure(
            "ct",
            request(&layers, Some(seg.id()), &[("RT", fourteen.clone())]),
        );
        settle(&store, 1000.0);
        let beside = store.state("ct").unwrap();
        assert_eq!(beside.plan.edited, Some(0));
        assert_eq!(planned(&beside), 1 + 12);
        assert_eq!((beside.dropped, beside.unplaced), (0, 2));
        assert_eq!(beside.left_out.len(), 2);
        let drawn: Vec<SurfaceKey> = object_keys(&beside.keys, &beside.plan)
            .into_iter()
            .flatten()
            .collect();
        assert!(beside.left_out.iter().all(|k| !drawn.contains(k)));
    }
}
