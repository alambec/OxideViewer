//! Volumes overlaid on other series (PET fusion, RT Dose), built from the
//! frames of their `SeriesStore` as they arrive, whatever the frame cache
//! holds: one per overlaid series (or instance of a series), shared by the
//! cells, forgotten when no cell uses it any more. Created under the
//! workspace `Owner`. A build may ask for what each plane of its volume
//! holds as the plane completes (`PlaneStats`: the 3D of an MR), so that the
//! task finishing the volume never reads all of it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::volume::{Volume, VolumeBuilder, VolumeError};
use oxideviewer_core::vrt::sample_step;

use crate::data::{DownloadPriority, FrameSink, SeriesStore};
use crate::i18n::tr;

/// Memory allowed for one overlaid volume (as an MPR volume).
pub const OVERLAY_BUDGET_BYTES: usize = 512 << 20;

/// An overlaid volume: a series, or the frames of one of its instances.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OverlayKey {
    pub series: String,
    pub frames: Option<Range<usize>>,
}

impl OverlayKey {
    pub fn series(series: &str) -> OverlayKey {
        OverlayKey {
            series: series.to_owned(),
            frames: None,
        }
    }
}

/// Where an overlaid volume stands.
#[derive(Debug)]
pub enum OverlayVolumeState<T> {
    Loading { loaded: usize, total: usize },
    Ready(Arc<T>),
    Failed(String),
}

impl<T> Clone for OverlayVolumeState<T> {
    fn clone(&self) -> Self {
        match self {
            OverlayVolumeState::Loading { loaded, total } => OverlayVolumeState::Loading {
                loaded: *loaded,
                total: *total,
            },
            OverlayVolumeState::Ready(v) => OverlayVolumeState::Ready(v.clone()),
            OverlayVolumeState::Failed(e) => OverlayVolumeState::Failed(e.clone()),
        }
    }
}

impl<T> PartialEq for OverlayVolumeState<T> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                OverlayVolumeState::Loading { loaded, total },
                OverlayVolumeState::Loading {
                    loaded: l,
                    total: t,
                },
            ) => (loaded, total) == (l, t),
            (OverlayVolumeState::Ready(a), OverlayVolumeState::Ready(b)) => Arc::ptr_eq(a, b),
            (OverlayVolumeState::Failed(a), OverlayVolumeState::Failed(b)) => a == b,
            _ => false,
        }
    }
}

impl<T> OverlayVolumeState<T> {
    pub fn ready(&self) -> Option<&Arc<T>> {
        match self {
            OverlayVolumeState::Ready(v) => Some(v),
            _ => None,
        }
    }
}

/// What builds the overlay of a finished volume: the volume, the stack it
/// comes from and the frames of the stack it holds.
pub type BuildOverlay<T> = fn(Volume, &ImageStack, Range<usize>) -> Result<T, String>;

/// What builds the overlay of a finished volume from what was gathered
/// plane by plane (`ensure_key_watched`).
pub type BuildWatched<T> = fn(Volume, &ImageStack, Range<usize>, PlaneStats) -> Result<T, String>;

/// What the frames `range` of a stack ask to gather from each plane of their
/// volume: `(largest magnitude, regular sample)`.
pub type WatchOverlay = fn(&ImageStack, Range<usize>) -> (bool, bool);

/// What was gathered from the planes of a volume as each completed (its
/// values final: block means of a reduced volume), in whatever order they
/// came; each plane is seen once.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaneStats {
    /// Largest magnitude `|v|`, when asked for and once a plane was seen.
    pub max: Option<f32>,
    /// The voxels of the regular sample of the whole volume (index a
    /// multiple of `sample_step(len)`, as `core::vrt::reference_intensity`
    /// takes them), when asked for.
    pub sample: Option<Vec<f32>>,
    watch_max: bool,
    /// Step of the sample, at least 1 (`observe` takes it so, even of a
    /// `Default` value).
    step: usize,
    plane_len: usize,
}

impl PlaneStats {
    /// Gathers from the planes of a volume of `dims` (columns, rows,
    /// slices) its largest magnitude if `max`, its regular sample if `sample`.
    pub fn new(dims: [usize; 3], max: bool, sample: bool) -> PlaneStats {
        let plane_len = dims[0].saturating_mul(dims[1]);
        let len = plane_len.saturating_mul(dims[2]);
        PlaneStats {
            max: None,
            sample: sample.then(Vec::new),
            watch_max: max,
            step: sample_step(len).max(1),
            plane_len,
        }
    }

    /// Plane `k` of the volume, complete: well under a millisecond for a
    /// 512² plane.
    pub fn observe(&mut self, k: usize, plane: &[f32]) {
        if self.watch_max
            && let Some(m) = largest_magnitude(plane)
        {
            self.max = Some(self.max.map_or(m, |old| old.max(m)));
        }
        if let Some(sample) = self.sample.as_mut() {
            // The first index of the plane that is a multiple of the step.
            let step = self.step.max(1);
            let start = k.saturating_mul(self.plane_len);
            let skip = (step - start % step) % step;
            sample.extend(plane.iter().skip(skip).step_by(step));
        }
    }

    /// After native slice `slice` was inserted (for the first time) into
    /// `builder`: the plane it completed, if it did.
    pub fn after_insert(&mut self, builder: &VolumeBuilder, slice: usize) {
        let k = builder.plane_of(slice);
        if let Some(plane) = builder.complete_plane(k) {
            self.observe(k, plane);
        }
    }
}

/// Largest `|v|` of `values` (NaN ignored), `None` when empty: eight lanes,
/// so that the wasm build makes one comparison per value without a chain of
/// `max`.
pub fn largest_magnitude(values: &[f32]) -> Option<f32> {
    const LANES: usize = 8;
    if values.is_empty() {
        return None;
    }
    let mut lanes = [f32::NEG_INFINITY; LANES];
    let (chunks, rest) = values.as_chunks::<LANES>();
    for chunk in chunks {
        for (lane, &v) in lanes.iter_mut().zip(chunk) {
            let v = v.abs();
            if v > *lane {
                *lane = v;
            }
        }
    }
    let mut max = f32::NEG_INFINITY;
    for v in lanes.into_iter().chain(rest.iter().map(|v| v.abs())) {
        if v > max {
            max = v;
        }
    }
    Some(max)
}

/// Block size (columns, rows, slices) by which the volume of frames
/// `range` of a stack is reduced, chosen once its metadata is loaded.
pub type ReduceOverlay = fn(&ImageStack, Range<usize>) -> [u32; 3];

fn native_size(_: &ImageStack, _: Range<usize>) -> [u32; 3] {
    [1, 1, 1]
}

/// Overlays at native resolution (PET, dose).
pub const NO_REDUCTION: ReduceOverlay = native_size;

/// The builder of frames `frames` of `stack` reduced by `factors`, within
/// `memory::Budgets::overlay` (`OVERLAY_BUDGET_BYTES` on a workstation): the native size bounded without a reduction
/// (`for_frames`, as before reductions existed), the reduced size only with
/// one (a CT over the budget at native resolution can still be shown
/// reduced).
pub fn overlay_builder(
    stack: &ImageStack,
    frames: Range<usize>,
    factors: [u32; 3],
) -> Result<VolumeBuilder, VolumeError> {
    if factors == [1, 1, 1] {
        VolumeBuilder::for_frames(stack, frames, crate::memory::budgets().overlay)
    } else {
        VolumeBuilder::for_frames_reduced(stack, frames, factors, crate::memory::budgets().overlay)
    }
}

/// The overlaid volumes of the workspace.
pub struct OverlayVolumes<T: Send + Sync + 'static> {
    states: RwSignal<HashMap<OverlayKey, OverlayVolumeState<T>>>,
    stores: StoredValue<HashMap<OverlayKey, SeriesStore>>,
}

impl<T: Send + Sync + 'static> Clone for OverlayVolumes<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Send + Sync + 'static> Copy for OverlayVolumes<T> {}

impl<T: Send + Sync + 'static> Default for OverlayVolumes<T> {
    fn default() -> Self {
        OverlayVolumes::new()
    }
}

impl<T: Send + Sync + 'static> OverlayVolumes<T> {
    /// To be called by the workspace: its owner keeps the volumes.
    pub fn new() -> OverlayVolumes<T> {
        OverlayVolumes {
            states: RwSignal::new(HashMap::new()),
            stores: StoredValue::new(HashMap::new()),
        }
    }

    /// State of the volume of `key` (tracked).
    pub fn state_of(&self, key: &OverlayKey) -> Option<OverlayVolumeState<T>> {
        self.states.with(|m| m.get(key).cloned())
    }

    /// The volume of `key` if built (untracked).
    pub fn ready_of_untracked(&self, key: &OverlayKey) -> Option<Arc<T>> {
        self.states
            .try_with_untracked(|m| m.get(key).and_then(|s| s.ready().cloned()))
            .flatten()
    }

    /// Starts building the volume of `key` from the frames of `store` as
    /// they arrive, reduced by the blocks `reduce` chooses (`NO_REDUCTION`:
    /// native); idempotent. Another volume of the same store being built is
    /// dropped (a store feeds one volume at a time). `unreadable` says how
    /// many frames could not be read.
    pub fn ensure_key(
        &self,
        store: &SeriesStore,
        key: OverlayKey,
        build: BuildOverlay<T>,
        reduce: ReduceOverlay,
        unreadable: fn(usize) -> String,
    ) {
        let build = Rc::new(move |volume, stack: &ImageStack, range, _: PlaneStats| {
            build(volume, stack, range)
        });
        let unreadable = Rc::new(move |_: &ImageStack, n| unreadable(n));
        self.ensure_with(store, key, build, reduce, None, unreadable);
    }

    /// `ensure_key`, gathering from each plane what `watch` asks for as the
    /// plane completes (in the frame sink, a plane at a time), given to
    /// `build` with the volume; `unreadable` also reads the stack.
    pub fn ensure_key_watched(
        &self,
        store: &SeriesStore,
        key: OverlayKey,
        build: BuildWatched<T>,
        reduce: ReduceOverlay,
        watch: WatchOverlay,
        unreadable: fn(&ImageStack, usize) -> String,
    ) {
        let (build, unreadable) = (Rc::new(build), Rc::new(unreadable));
        self.ensure_with(store, key, build, reduce, Some(watch), unreadable);
    }

    #[allow(clippy::type_complexity)]
    fn ensure_with(
        &self,
        store: &SeriesStore,
        key: OverlayKey,
        build: Rc<dyn Fn(Volume, &ImageStack, Range<usize>, PlaneStats) -> Result<T, String>>,
        reduce: ReduceOverlay,
        watch: Option<WatchOverlay>,
        unreadable: Rc<dyn Fn(&ImageStack, usize) -> String>,
    ) {
        if self.stores.with_value(|m| m.contains_key(&key)) {
            return;
        }
        let others: Vec<OverlayKey> = self.stores.with_value(|m| {
            m.keys()
                .filter(|k| k.series == key.series)
                .cloned()
                .collect()
        });
        if !others.is_empty() {
            let keep: Vec<OverlayKey> = self.stores.with_value(|m| {
                m.keys()
                    .filter(|k| k.series != key.series)
                    .cloned()
                    .collect()
            });
            self.retain_keys(&keep);
        }
        self.stores
            .update_value(|m| _ = m.insert(key.clone(), store.clone()));
        let (states, stores) = (self.states, self.stores);
        states.update(|m| {
            _ = m.insert(
                key.clone(),
                OverlayVolumeState::Loading {
                    loaded: 0,
                    total: 0,
                },
            )
        });
        store.set_whole_series(true);
        let store = store.clone();
        leptos::task::spawn_local(async move {
            let set = {
                let key = key.clone();
                move |state: OverlayVolumeState<T>| {
                    // Released meanwhile: nothing to publish.
                    if stores
                        .try_with_value(|m| m.contains_key(&key))
                        .unwrap_or(false)
                    {
                        states.try_update(|m| _ = m.insert(key.clone(), state));
                    }
                }
            };
            let release = |store: &SeriesStore| {
                store.set_frame_sink(None);
                store.set_whole_series(false);
                store.set_frame_range(None);
            };
            let stack = match wait_stack(&store).await {
                Ok(stack) => stack,
                Err(e) => {
                    release(&store);
                    set(OverlayVolumeState::Failed(e));
                    return;
                }
            };
            // The queue exists once the stack is published.
            store.set_frame_range(key.frames.clone());
            let range = key.frames.clone().unwrap_or(0..stack.len());
            let factors = reduce(&stack, range.clone());
            let builder = match overlay_builder(&stack, range.clone(), factors) {
                Ok(builder) => builder,
                Err(e) => {
                    release(&store);
                    set(OverlayVolumeState::Failed(e.to_string()));
                    return;
                }
            };
            let total = builder.slices();
            let stats = watch.map(|watch| {
                let (max, sample) = watch(&stack, range.clone());
                PlaneStats::new(builder.dims(), max, sample)
            });
            let stats = Rc::new(RefCell::new(stats));
            let cell = Rc::new(RefCell::new(Some(builder)));
            let sink: FrameSink = {
                let (cell, store, set, stack, range, stats, build) = (
                    cell.clone(),
                    store.clone(),
                    set.clone(),
                    stack.clone(),
                    range.clone(),
                    stats.clone(),
                    build.clone(),
                );
                Rc::new(move |index, frame| {
                    if !range.contains(&index) {
                        return;
                    }
                    let slice = index - range.start;
                    let mut slot = cell.borrow_mut();
                    let Some(builder) = slot.as_mut() else {
                        return;
                    };
                    let fresh = !builder.has(slice);
                    if !builder.insert(slice, &frame.values) || !fresh {
                        return;
                    }
                    if let Some(stats) = stats.borrow_mut().as_mut() {
                        stats.after_insert(builder, slice);
                    }
                    let missing = builder.missing();
                    if missing > 0 {
                        set(OverlayVolumeState::Loading {
                            loaded: total - missing,
                            total,
                        });
                        return;
                    }
                    let Some(builder) = slot.take() else {
                        return;
                    };
                    drop(slot);
                    release(&store);
                    set(match builder.finish() {
                        Ok(volume) => match build(
                            volume,
                            &stack,
                            range.clone(),
                            stats.take().unwrap_or_default(),
                        ) {
                            Ok(overlay) => OverlayVolumeState::Ready(Arc::new(overlay)),
                            Err(e) => OverlayVolumeState::Failed(e),
                        },
                        Err(e) => OverlayVolumeState::Failed(e.to_string()),
                    });
                })
            };
            store.set_frame_sink(Some(sink));
            // Frames that will never come: the volume cannot be built.
            loop {
                if cell.borrow().is_none() {
                    return;
                }
                let released = !stores
                    .try_with_value(|m| m.contains_key(&key))
                    .unwrap_or(false);
                if released {
                    return;
                }
                if store.progress().is_none() && store.failure_count() > 0 {
                    release(&store);
                    set(OverlayVolumeState::Failed(unreadable(
                        &stack,
                        store.failure_count(),
                    )));
                    return;
                }
                crate::pages::viewer::sleep(500).await;
            }
        });
    }

    /// Forgets the volume of `key` if it failed (its store already
    /// released), so that the next `ensure_key` builds it again; returns
    /// whether it had failed.
    pub fn forget_failed(&self, key: &OverlayKey) -> bool {
        let failed = self
            .states
            .try_with_untracked(|m| matches!(m.get(key), Some(OverlayVolumeState::Failed(_))))
            .unwrap_or(false);
        if failed {
            self.stores.update_value(|m| _ = m.remove(key));
            self.states.update(|m| _ = m.remove(key));
        }
        failed
    }

    /// Sets the state of `key` with no store behind it (tests).
    #[cfg(test)]
    pub(crate) fn insert_state(&self, key: OverlayKey, state: OverlayVolumeState<T>) {
        self.states.update(|m| _ = m.insert(key, state));
    }

    /// Forgets the volumes whose key is not in `used`.
    pub fn retain_keys(&self, used: &[OverlayKey]) {
        let gone: Vec<(OverlayKey, SeriesStore)> = self
            .stores
            .try_with_value(|m| {
                m.iter()
                    .filter(|(key, _)| !used.contains(key))
                    .map(|(key, s)| (key.clone(), s.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let stale = self
            .states
            .try_with_untracked(|m| m.keys().any(|key| !used.contains(key)))
            .unwrap_or(false);
        if gone.is_empty() && !stale {
            return;
        }
        for (key, store) in &gone {
            store.set_frame_sink(None);
            store.set_whole_series(false);
            store.set_frame_range(None);
            self.stores.update_value(|m| _ = m.remove(key));
        }
        self.states
            .update(|m| m.retain(|key, _| used.contains(key)));
    }
}

/// The stack of `store`, once its metadata is loaded.
pub async fn wait_stack(store: &SeriesStore) -> Result<Arc<ImageStack>, String> {
    for _ in 0..600 {
        match store.stack() {
            Some(Ok(s)) => return Ok(s),
            Some(Err(e)) => return Err(e),
            None => crate::pages::viewer::sleep(100).await,
        }
    }
    Err(tr("la série ne se charge pas").into())
}

/// Download priority of the overlaid series of the visible cells
/// (`(cell, series)`): that of their cell, the best one when overlaid in
/// several.
pub fn overlay_priorities(
    cells: &[(usize, Vec<String>)],
    active: usize,
) -> Vec<(String, DownloadPriority)> {
    let mut best: HashMap<String, DownloadPriority> = HashMap::new();
    for (cell, series) in cells {
        let priority = if *cell == active {
            DownloadPriority::Active
        } else {
            DownloadPriority::Shown(*cell)
        };
        for uid in series {
            best.entry(uid.clone())
                .and_modify(|p| *p = (*p).min(priority))
                .or_insert(priority);
        }
    }
    let mut list: Vec<_> = best.into_iter().collect();
    list.sort();
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::study::{InstanceMeta, sort_instances};
    use serde_json::json;

    #[test]
    fn plane_stats_never_step_by_zero() {
        // Of an empty volume, and of a default value given a sample.
        let mut empty = PlaneStats::new([0, 0, 0], true, true);
        empty.observe(0, &[]);
        assert_eq!(empty.sample, Some(Vec::new()));
        let mut default = PlaneStats {
            sample: Some(Vec::new()),
            ..PlaneStats::default()
        };
        default.observe(0, &[1.0, 2.0]);
        assert_eq!(default.sample, Some(vec![1.0, 2.0]));
        // Magnitudes: the largest |v|, NaN ignored.
        assert_eq!(largest_magnitude(&[3.0, -7.0, f32::NAN, 5.0]), Some(7.0));
        assert_eq!(largest_magnitude(&[-1.0; 19]), Some(1.0));
        assert_eq!(largest_magnitude(&[]), None);
    }

    /// Three slices of `size` × `size` pixels.
    fn stack(size: u16) -> ImageStack {
        let mut instances: Vec<InstanceMeta> = (0..3)
            .map(|k| {
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("2.{k}")]},
                        "00280010": {"vr": "US", "Value": [size]},
                        "00280011": {"vr": "US", "Value": [size]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [0.0, 0.0, 2.0 * k as f64]},
                        "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                        "00280030": {"vr": "DS", "Value": [0.5, 0.5]}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        sort_instances(&mut instances);
        ImageStack::from_series(instances)
    }

    #[test]
    fn unreduced_overlays_keep_the_native_budget() {
        // 3 × 8192 × 8192 voxels of 4 bytes: 768 MiB, over the budget.
        let large = stack(8192);
        let refused = overlay_builder(&large, 0..3, NO_REDUCTION(&large, 0..3)).unwrap_err();
        assert!(
            matches!(refused, VolumeError::TooLarge { .. }),
            "{refused:?}"
        );
        // As before the reduction existed, and as a reduced builder with
        // factors 1 would refuse it.
        assert_eq!(
            Some(&refused),
            VolumeBuilder::for_frames(&large, 0..3, OVERLAY_BUDGET_BYTES)
                .err()
                .as_ref()
        );
        assert_eq!(
            Some(&refused),
            VolumeBuilder::for_frames_reduced(&large, 0..3, [1, 1, 1], OVERLAY_BUDGET_BYTES)
                .err()
                .as_ref()
        );
        assert_eq!(
            overlay_builder(&stack(64), 0..3, [1, 1, 1])
                .unwrap()
                .reduction(),
            [1, 1, 1]
        );
    }

    #[test]
    fn reduced_overlays_are_bounded_by_their_reduced_size() {
        // Halved in the plane: 192 MiB, whatever the native size.
        let large = stack(8192);
        let builder = overlay_builder(&large, 0..3, [2, 2, 1]).unwrap();
        assert_eq!((builder.reduction(), builder.slices()), ([2, 2, 1], 3));
        assert!(matches!(
            overlay_builder(&large, 0..2, [2, 2, 1]),
            Err(VolumeError::Irregular(_))
        ));
    }

    #[test]
    fn overlay_key_distinguishes_instances() {
        let a = OverlayKey {
            series: "dose".into(),
            frames: Some(0..40),
        };
        let b = OverlayKey {
            series: "dose".into(),
            frames: Some(40..80),
        };
        assert_ne!(a, b);
        assert_ne!(a, OverlayKey::series("dose"));
        assert_eq!(OverlayKey::series("pet"), OverlayKey::series("pet"));
    }

    #[test]
    fn overlays_get_the_priority_of_their_best_cell() {
        let cells = [
            (1, vec!["pet".to_owned()]),
            (0, vec!["pet".to_owned(), "dose".to_owned()]),
            (2, vec!["other".to_owned()]),
        ];
        assert_eq!(
            overlay_priorities(&cells, 1),
            vec![
                ("dose".to_owned(), DownloadPriority::Shown(0)),
                ("other".to_owned(), DownloadPriority::Shown(2)),
                ("pet".to_owned(), DownloadPriority::Active),
            ]
        );
    }

    #[test]
    fn two_overlays_in_one_cell_share_its_priority() {
        let cells = [(0, vec!["pet".to_owned(), "dose".to_owned()])];
        let list = overlay_priorities(&cells, 0);
        assert!(list.iter().all(|(_, p)| *p == DownloadPriority::Active));
        assert_eq!(list.len(), 2);
    }
}
