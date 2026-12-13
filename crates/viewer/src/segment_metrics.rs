//! Measurements of each segment of a segmentation layer, kept up to date
//! as it is painted (BF-20). [`MetricsCache`] keeps what
//! `core::seg::metrics::slice_metrics` says about each slice with the write
//! stamp it was measured at, so that the end of a stroke re-measures only
//! the slices it stamped, and a slice measured before its frame was decoded
//! once that frame arrives. [`layer_metrics`] is the `Memo` of a layer's
//! segments, created once per layer under its series' `Owner` (it outlives
//! the panel rows that read it); it measures at most [`STEP_MS`] of the main
//! thread at a time (a loaded SEG of hundreds of slices goes in several
//! tasks). [`report_metrics`] measures a layer for a report, in steps, once
//! the frames of its characterised segments' slices are decoded.
//! [`summary`] is the text under each segment of the panel.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use leptos::prelude::*;
use oxideviewer_core::seg::Labelmap;
use oxideviewer_core::seg::metrics::{
    SOLID_COMPONENT_HU, SegmentMetrics, SliceMetrics, combine, slice_metrics, slice_thicknesses,
};
use oxideviewer_core::stack::ImageStack;

use crate::data::{DecodedFrame, SeriesStore};
use crate::i18n::{Lang, translate};
use crate::segmentation::SegmentationState;

/// Main-thread time one run of a layer's `Memo` may spend measuring slices
/// before it leaves the rest to a next task.
pub const STEP_MS: f64 = 8.0;

/// What the measurements of the slices were made with: a change measures
/// every slice again.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Basis {
    cols: usize,
    rows: usize,
    slices: usize,
    spacing: Option<(f64, f64)>,
    solid: Option<f32>,
}

struct CachedSlice {
    /// Measured without values: its frame was not decoded yet.
    waiting: bool,
    labels: BTreeMap<u8, SliceMetrics>,
}

/// Measurements of every labelled slice of a labelmap, by slice.
#[derive(Default)]
pub struct MetricsCache {
    basis: Option<Basis>,
    /// Stamp of each slice when last measured (or found unallocated).
    seen: Vec<u64>,
    slices: BTreeMap<usize, CachedSlice>,
    /// Labels whose slices changed since the last [`Self::take_changed`].
    changed: BTreeSet<u8>,
}

/// `(col_spacing, row_spacing)` when both are finite and positive, else
/// `None` (the series is then measured in pixels).
pub fn usable_spacing(col_spacing: f64, row_spacing: f64) -> Option<(f64, f64)> {
    let ok = |s: f64| s.is_finite() && s > 0.0;
    (ok(col_spacing) && ok(row_spacing)).then_some((col_spacing, row_spacing))
}

impl MetricsCache {
    /// Measures the slices of `map` written since they were last measured,
    /// and those measured without values whose frame `values` now gives
    /// (`None`: not decoded yet; a frame without values, a colour one, gives
    /// no statistics and is not waited for). Returns the number of slices
    /// measured.
    pub fn update(
        &mut self,
        map: &Labelmap,
        spacing: Option<(f64, f64)>,
        values: &dyn Fn(usize) -> Option<Arc<DecodedFrame>>,
        solid: Option<f32>,
    ) -> usize {
        self.update_within(map, spacing, values, solid, &|| false).0
    }

    /// [`Self::update`] stopping, between two slices, once `out_of_time`
    /// says so: returns the slices measured and whether every slice is up
    /// to date (otherwise a next call goes on).
    pub fn update_within(
        &mut self,
        map: &Labelmap,
        spacing: Option<(f64, f64)>,
        values: &dyn Fn(usize) -> Option<Arc<DecodedFrame>>,
        solid: Option<f32>,
        out_of_time: &dyn Fn() -> bool,
    ) -> (usize, bool) {
        // Never a hull of non-finite corners.
        let spacing = spacing.and_then(|(c, r)| usable_spacing(c, r));
        let basis = Basis {
            cols: map.cols,
            rows: map.rows,
            slices: map.slices,
            spacing,
            solid,
        };
        if self.basis != Some(basis) {
            let labels = self.labels();
            *self = MetricsCache {
                basis: Some(basis),
                seen: vec![0; map.slices],
                slices: BTreeMap::new(),
                changed: self.changed.union(&labels).copied().collect(),
            };
        }
        let total = map.cols * map.rows;
        let mut measured = 0;
        for k in 0..map.slices {
            let stamp = map.stamp(k);
            let stale = self.seen[k] != stamp;
            let waiting = self.slices.get(&k).is_some_and(|s| s.waiting);
            if !stale && !waiting {
                continue;
            }
            if !map.is_allocated(k) {
                // Never written to (a new labelmap): nothing to measure.
                self.forget(k);
                self.seen[k] = stamp;
                continue;
            }
            let frame = values(k);
            if !stale && frame.is_none() {
                continue;
            }
            let usable = frame.as_ref().filter(|f| {
                f.values.len() >= total
                    && f.width as usize == map.cols
                    && f.height as usize == map.rows
            });
            let labels = slice_metrics(
                map.slice(k),
                map.cols,
                map.rows,
                spacing,
                usable.map(|f| f.values.as_slice()),
                solid,
            );
            self.forget(k);
            self.changed.extend(labels.keys().copied());
            if !labels.is_empty() {
                let waiting = frame.is_none();
                self.slices.insert(k, CachedSlice { waiting, labels });
            }
            self.seen[k] = stamp;
            measured += 1;
            if k + 1 < map.slices && out_of_time() {
                return (measured, false);
            }
        }
        (measured, true)
    }

    /// Drops what slice `k` said, its labels changed.
    fn forget(&mut self, k: usize) {
        if let Some(old) = self.slices.remove(&k) {
            self.changed.extend(old.labels.keys().copied());
        }
    }

    /// Measurements of segment `label` over its slices; `thicknesses` by
    /// slice (1 beyond). `None` without a pixel of it.
    pub fn segment_metrics(
        &self,
        label: u8,
        thicknesses: &[f64],
        in_pixels: bool,
        solid: bool,
    ) -> Option<SegmentMetrics> {
        let slices: Vec<(usize, f64, &SliceMetrics)> = self
            .slices
            .iter()
            .filter_map(|(&k, s)| {
                let m = s.labels.get(&label)?;
                Some((k, thicknesses.get(k).copied().unwrap_or(1.0), m))
            })
            .collect();
        combine(&slices, in_pixels, solid)
    }

    /// Whether a slice was measured without the values its frame will give.
    pub fn waiting(&self) -> bool {
        self.slices.values().any(|s| s.waiting)
    }

    /// Slices holding one of `labels` measured without the values their
    /// frame will give, in order.
    pub fn waiting_slices(&self, labels: &BTreeSet<u8>) -> Vec<usize> {
        self.slices
            .iter()
            .filter(|(_, s)| s.waiting && s.labels.keys().any(|l| labels.contains(l)))
            .map(|(&k, _)| k)
            .collect()
    }

    /// Slices holding a label, in order.
    pub fn slices(&self) -> Vec<usize> {
        self.slices.keys().copied().collect()
    }

    /// Labels of the measured slices.
    pub fn labels(&self) -> BTreeSet<u8> {
        self.slices
            .values()
            .flat_map(|s| s.labels.keys().copied())
            .collect()
    }

    /// Labels whose slices changed since the last call.
    pub fn take_changed(&mut self) -> BTreeSet<u8> {
        std::mem::take(&mut self.changed)
    }
}

/// A layer's cache and the segment measurements it last gave.
#[derive(Default)]
struct LayerCache {
    cache: MetricsCache,
    metrics: BTreeMap<u8, SegmentMetrics>,
    /// Stack the thicknesses are those of.
    stack: Option<Arc<ImageStack>>,
    thicknesses: Vec<f64>,
}

thread_local! {
    /// The `Memo` of each layer, by `SegmentationState::id`.
    /// Its cache (disposed with the `Memo`, and telling when).
    static LAYERS: std::cell::RefCell<HashMap<u32, Layer>> =
        std::cell::RefCell::new(HashMap::new());
}

type LayerMemo = Memo<BTreeMap<u8, SegmentMetrics>>;
type Layer = (LayerMemo, StoredValue<LayerCache, LocalStorage>);

/// Whether `stack` is a CT (its solid component is measured).
fn is_ct(stack: &ImageStack) -> bool {
    stack
        .instances
        .first()
        .is_some_and(|m| m.raw.str(dicom_dictionary_std::tags::MODALITY).as_deref() == Some("CT"))
}

/// Pixel spacing of `stack`'s slices, when usable.
pub fn stack_spacing(stack: &ImageStack) -> Option<(f64, f64)> {
    let plane = stack.plane(0)?;
    usable_spacing(plane.col_spacing, plane.row_spacing)
}

/// Whether the frames of `stack` have modality values (not colour ones,
/// palette indices included).
pub fn has_values(stack: &ImageStack) -> bool {
    stack
        .instances
        .first()
        .and_then(|m| m.pixel.as_ref())
        .is_some_and(|p| !p.is_color())
}

/// Measurements of the segments of `seg`, a layer of `store`'s series (its
/// source series for an MPR plane), by segment number. Recomputed when an
/// edit is over (`settled`) and, while a measured slice waits for its
/// frame, when frames arrive (`version`); the same `Memo` for every call
/// with that layer, owned by the series' store.
pub fn layer_metrics(
    seg: &SegmentationState,
    store: &SeriesStore,
) -> Memo<BTreeMap<u8, SegmentMetrics>> {
    let store = store.source_store();
    LAYERS.with_borrow_mut(|layers| {
        layers.retain(|_, (_, cache)| !cache.is_disposed());
        if let Some((memo, _)) = layers.get(&seg.id()) {
            return *memo;
        }
        let id = seg.id();
        let seg = seg.clone();
        let owner = store.owner();
        let make = move || {
            let cache = StoredValue::new_local(LayerCache::default());
            // Moved when a run leaves slices to measure to a next task.
            let more = RwSignal::new(0u64);
            let memo = Memo::new(move |previous: Option<&BTreeMap<u8, SegmentMetrics>>| {
                seg.settled();
                more.track();
                let Some(Ok(stack)) = store.stack() else {
                    return BTreeMap::new();
                };
                let spacing = stack_spacing(&stack);
                let ct = is_ct(&stack);
                let start = js_sys::Date::now();
                let out_of_time = || js_sys::Date::now() - start > STEP_MS;
                let frame = |k: usize| store.frame(k);
                let done = cache.try_update_value(|c| {
                    let solid = ct.then_some(SOLID_COMPONENT_HU);
                    let (_, done) = seg.with_labelmap(|map| {
                        c.cache
                            .update_within(map, spacing, &frame, solid, &out_of_time)
                    });
                    if !done {
                        return false;
                    }
                    let mut changed = c.cache.take_changed();
                    if !c.stack.as_ref().is_some_and(|s| Arc::ptr_eq(s, &stack)) {
                        let planes: Vec<_> = (0..stack.len()).map(|i| stack.plane(i)).collect();
                        c.thicknesses = slice_thicknesses(&planes);
                        c.stack = Some(stack.clone());
                        changed.extend(c.metrics.keys().copied());
                    }
                    for label in changed {
                        match c
                            .cache
                            .segment_metrics(label, &c.thicknesses, spacing.is_none(), ct)
                        {
                            Some(m) => c.metrics.insert(label, m),
                            None => c.metrics.remove(&label),
                        };
                    }
                    true
                });
                let Some(done) = done else {
                    return BTreeMap::new();
                };
                if !done {
                    // The rest in a next task; until then, what was known.
                    set_timeout(
                        move || {
                            more.try_update(|n| *n += 1);
                        },
                        std::time::Duration::ZERO,
                    );
                    return previous.cloned().unwrap_or_default();
                }
                let (waiting, metrics) = cache
                    .try_with_value(|c| (c.cache.waiting(), c.metrics.clone()))
                    .unwrap_or_default();
                if waiting {
                    store.version();
                }
                metrics
            });
            (memo, cache)
        };
        let layer = match owner {
            Some(owner) => owner.with(make),
            None => make(),
        };
        layers.insert(id, layer);
        layer.0
    })
}

/// Measurements of a layer made for a report, over every slice.
#[derive(Default)]
pub struct ReportMeasure {
    pub metrics: BTreeMap<u8, SegmentMetrics>,
    cache: MetricsCache,
}

impl ReportMeasure {
    /// Slices of `labels` whose values are not decoded yet.
    pub fn waiting_for(&self, labels: &BTreeSet<u8>) -> Vec<usize> {
        self.cache.waiting_slices(labels)
    }
}

/// Measurements of the segments of `seg` (a layer of `store`'s series, its
/// source series for an MPR plane) made for a report, over every slice,
/// with the frames decoded so far, [`STEP_MS`] of the main thread at a
/// time; a slice painted meanwhile is measured again. Untracked. `None`
/// when the viewer is left (before or between steps): nothing of it may be
/// read any more.
pub async fn measure_now(seg: &SegmentationState, store: &SeriesStore) -> Option<ReportMeasure> {
    let store = store.source_store();
    if store.is_disposed() {
        return None;
    }
    let Some(Ok(stack)) = untrack(|| store.stack()) else {
        return Some(ReportMeasure::default());
    };
    let spacing = stack_spacing(&stack);
    let ct = is_ct(&stack);
    let solid = ct.then_some(SOLID_COMPONENT_HU);
    let mut cache = MetricsCache::default();
    let frame = |k: usize| store.frame(k);
    loop {
        let start = js_sys::Date::now();
        let out_of_time = || js_sys::Date::now() - start > STEP_MS;
        let (measured, done) = untrack(|| {
            seg.with_labelmap(|map| cache.update_within(map, spacing, &frame, solid, &out_of_time))
        });
        if done && measured == 0 {
            break;
        }
        crate::pages::viewer::sleep(0).await;
        if store.is_disposed() {
            return None;
        }
    }
    let planes: Vec<_> = (0..stack.len()).map(|i| stack.plane(i)).collect();
    let thicknesses = slice_thicknesses(&planes);
    let metrics = cache
        .labels()
        .into_iter()
        .filter_map(|label| {
            let m = cache.segment_metrics(label, &thicknesses, spacing.is_none(), ct)?;
            Some((label, m))
        })
        .collect();
    Some(ReportMeasure { metrics, cache })
}

/// Why [`report_metrics`] gives no measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportWait {
    /// That many slices could not be had in time, or failed again.
    Missing(usize),
    /// The viewer was left: say nothing, touch nothing.
    Left,
}

/// How long a report waits for the values of its segments' slices.
pub const VALUES_WAIT_MS: f64 = 30_000.0;

/// Measurements of `seg` for a report holding segments `labels`, once the
/// frames of their slices are decoded: those still missing are requested
/// before any other (`SeriesStore::set_report_frames`), `waiting(n)` told
/// how many remain (it returns false once nobody listens: the viewer was
/// left); `Err(Missing(n))` when `n` slices could not be had within
/// [`VALUES_WAIT_MS`] or failed again after one more try, `Err(Left)` when
/// the viewer was left meanwhile. Without labels, no wait.
pub async fn report_metrics(
    seg: &SegmentationState,
    store: &SeriesStore,
    labels: &BTreeSet<u8>,
    waiting: impl Fn(usize) -> bool,
) -> Result<BTreeMap<u8, SegmentMetrics>, ReportWait> {
    let source = store.source_store();
    let deadline = js_sys::Date::now() + VALUES_WAIT_MS;
    let mut retried = false;
    loop {
        let Some(measure) = measure_now(seg, &source).await else {
            return Err(ReportWait::Left);
        };
        let pending = measure.waiting_for(labels);
        if pending.is_empty() {
            source.set_report_frames(Vec::new());
            return Ok(measure.metrics);
        }
        let failed = |k: &usize| source.failure(*k).is_some();
        // Frames given up earlier get one more chance.
        if !retried && pending.iter().any(failed) {
            retried = true;
            source.retry_failed_frames();
        }
        if pending.iter().any(failed) || js_sys::Date::now() >= deadline {
            source.set_report_frames(Vec::new());
            return Err(ReportWait::Missing(pending.len()));
        }
        source.set_report_frames(pending.clone());
        loop {
            let left = pending
                .iter()
                .filter(|&&k| source.frame(k).is_none() && !failed(&k))
                .count();
            if left == 0 || js_sys::Date::now() >= deadline {
                break;
            }
            if !waiting(left) {
                source.set_report_frames(Vec::new());
                return Err(ReportWait::Left);
            }
            crate::pages::viewer::sleep(100).await;
            if source.is_disposed() {
                return Err(ReportWait::Left);
            }
        }
    }
}

/// `value` with `decimals` decimals in `lang`'s way: decimal comma in
/// French, German and Italian, thousands grouped when `group` (no-break space in
/// French, `,` in English, `.` in German and Italian); never « -0 ».
pub fn number_text(value: f64, decimals: usize, group: bool, lang: Lang) -> String {
    let scale = 10f64.powi(decimals as i32);
    let rounded = (value * scale).round() / scale;
    // No « -0,0 »: -0.0 + 0.0 is 0.0.
    let text = format!("{:.*}", decimals, rounded + 0.0);
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.as_str()),
    };
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let (thousands, decimal) = match lang {
        Lang::Fr => ('\u{a0}', ','),
        Lang::En => (',', '.'),
        Lang::De | Lang::It => ('.', ','),
    };
    let mut out = String::from(sign);
    for (i, c) in int.chars().enumerate() {
        if group && i > 0 && (int.len() - i) % 3 == 0 {
            out.push(thousands);
        }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push(decimal);
        out.push_str(frac);
    }
    out
}

/// What the panel shows of a segment's measurements, part by part.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    /// Volume (« 1 414 mm³ »), or voxels in pixels.
    pub size: String,
    /// Mean diameter, long × short axes: the link to the long axis' slice.
    pub axes: String,
    /// Mean ± standard deviation, or « valeurs en attente »; `None` for a
    /// series without values (colour).
    pub values: Option<String>,
    /// Solid component of a CT segment, once its values are known.
    pub solid: Option<String>,
    /// « en pixels » for a series without geometry.
    pub note: Option<String>,
}

/// The parts of `m`'s text in `lang`; `unit` is the modality value unit
/// (`HU`: whole values), `has_values` whether the series' frames have
/// values (missing ones are then still to come).
pub fn summary(m: &SegmentMetrics, unit: &str, has_values: bool, lang: Lang) -> Summary {
    let tr = |text: &'static str| translate(lang, text);
    let num = |v: f64, decimals: usize, group: bool| number_text(v, decimals, group, lang);
    let length = if m.in_pixels { "px" } else { "mm" };
    let size = if m.in_pixels {
        tr("{n} voxels").replace("{n}", &num(m.voxels as f64, 0, true))
    } else {
        format!("{} mm³", num(m.volume_mm3, 0, true))
    };
    let axes = format!(
        "Ø {} {length} ({} × {})",
        num(m.mean_diameter_mm, 1, false),
        num(m.long_axis_mm, 1, false),
        num(m.short_axis_mm, 1, false),
    );
    let decimals = if unit == "HU" { 0 } else { 1 };
    let with_unit = |text: String| {
        if unit.is_empty() {
            text
        } else {
            format!("{text} {unit}")
        }
    };
    let values = match &m.values {
        Some(v) => Some(with_unit(format!(
            "{} ± {}",
            num(v.mean, decimals, false),
            num(v.std_dev, decimals, false)
        ))),
        None => has_values.then(|| tr("valeurs en attente").to_owned()),
    };
    let solid = m
        .solid
        .as_ref()
        .filter(|_| m.values.is_some() && !m.in_pixels)
        .map(|s| {
            tr("Composante solide : {v} mm³ · Ø {d} mm")
                .replace("{v}", &num(s.volume_mm3, 0, true))
                .replace("{d}", &num(s.mean_diameter_mm, 1, false))
        });
    let note = m.in_pixels.then(|| tr("en pixels").to_owned());
    Summary {
        size,
        axes,
        values,
        solid,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::DecodedFrame;
    use oxideviewer_core::seg::Labelmap;

    const N: usize = 16;

    fn frame(value: f32) -> Arc<DecodedFrame> {
        Arc::new(DecodedFrame {
            width: N as u32,
            height: N as u32,
            values: vec![value; N * N],
            rgba: None,
            indices: None,
            min: value,
            max: value,
        })
    }

    fn square(map: &mut Labelmap, slice: usize, from: usize, to: usize, label: u8) {
        for r in from..to {
            for c in from..to {
                map.set(c, r, slice, label);
            }
        }
    }

    fn map_of(slices: usize) -> Labelmap {
        let mut map = Labelmap::new(N, N, slices);
        for k in 0..slices {
            square(&mut map, k, 4, 8, 1);
        }
        map
    }

    #[test]
    fn segment_metrics_skip_palette_color() {
        use oxideviewer_core::json::DicomJson;
        use oxideviewer_core::study::InstanceMeta;
        let stack_of = |photometric: &str, samples: u16| {
            let meta = InstanceMeta::from_json(
                &DicomJson::from_value(serde_json::json!({
                    "0020000D": {"vr": "UI", "Value": ["1"]},
                    "0020000E": {"vr": "UI", "Value": ["2"]},
                    "00080018": {"vr": "UI", "Value": ["3"]},
                    "00280002": {"vr": "US", "Value": [samples]},
                    "00280004": {"vr": "CS", "Value": [photometric]},
                    "00280010": {"vr": "US", "Value": [4]},
                    "00280011": {"vr": "US", "Value": [4]},
                    "00280100": {"vr": "US", "Value": [8]}
                }))
                .unwrap(),
            )
            .unwrap();
            ImageStack::from_series(vec![meta])
        };
        assert!(has_values(&stack_of("MONOCHROME2", 1)));
        assert!(!has_values(&stack_of("PALETTE COLOR", 1)));
        assert!(!has_values(&stack_of("RGB", 3)));
    }

    #[test]
    fn only_changed_slices_are_recomputed() {
        let mut map = map_of(5);
        let mut cache = MetricsCache::default();
        let values = |_: usize| Some(frame(100.0));
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &values, None), 5);
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &values, None), 0);
        square(&mut map, 2, 4, 10, 1);
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &values, None), 1);
        let m = cache
            .segment_metrics(1, &[2.0; 5], false, false)
            .expect("segment 1");
        assert_eq!(m.voxels, 4 * 16 + 36);
        assert_eq!(m.axis_slice, 2);
        assert_eq!(m.volume_mm3, (4.0 * 16.0 + 36.0) * 2.0);
    }

    #[test]
    fn slices_waiting_for_values_are_recomputed_when_they_arrive() {
        let map = map_of(5);
        let mut cache = MetricsCache::default();
        let missing = |k: usize| (k != 3).then(|| frame(100.0));
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &missing, None), 5);
        assert!(cache.waiting());
        let m = cache.segment_metrics(1, &[1.0; 5], false, false).unwrap();
        assert_eq!(m.values, None);
        // Still missing: nothing to redo.
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &missing, None), 0);
        let all = |_: usize| Some(frame(100.0));
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &all, None), 1);
        assert!(!cache.waiting());
        let m = cache.segment_metrics(1, &[1.0; 5], false, false).unwrap();
        assert_eq!(m.values.map(|v| v.mean), Some(100.0));
    }

    #[test]
    fn the_slices_waiting_for_values_are_listed_by_label() {
        let mut map = map_of(5);
        square(&mut map, 4, 10, 12, 2);
        let mut cache = MetricsCache::default();
        let missing = |k: usize| (k != 1 && k != 4).then(|| frame(100.0));
        cache.update(&map, Some((1.0, 1.0)), &missing, None);
        assert_eq!(cache.waiting_slices(&BTreeSet::from([1])), vec![1, 4]);
        assert_eq!(cache.waiting_slices(&BTreeSet::from([2])), vec![4]);
        assert!(cache.waiting_slices(&BTreeSet::from([3])).is_empty());
        let all = |_: usize| Some(frame(100.0));
        cache.update(&map, Some((1.0, 1.0)), &all, None);
        assert!(cache.waiting_slices(&BTreeSet::from([1, 2])).is_empty());
    }

    #[test]
    fn colour_frames_give_no_statistics_and_wait_for_nothing() {
        let map = map_of(2);
        let mut cache = MetricsCache::default();
        let colour = |_: usize| {
            Some(Arc::new(DecodedFrame {
                width: N as u32,
                height: N as u32,
                values: Vec::new(),
                rgba: Some(vec![0; N * N * 4]),
                indices: None,
                min: 0.0,
                max: 255.0,
            }))
        };
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &colour, None), 2);
        assert!(!cache.waiting());
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &colour, None), 0);
        let m = cache.segment_metrics(1, &[1.0; 2], false, false).unwrap();
        assert_eq!(m.values, None);
    }

    #[test]
    fn erased_slices_are_forgotten() {
        let mut map = map_of(4);
        let mut cache = MetricsCache::default();
        let values = |_: usize| Some(frame(0.0));
        cache.update(&map, Some((1.0, 1.0)), &values, None);
        assert_eq!(cache.slices(), vec![0, 1, 2, 3]);
        square(&mut map, 2, 4, 8, 0);
        assert_eq!(cache.update(&map, Some((1.0, 1.0)), &values, None), 1);
        assert_eq!(cache.slices(), vec![0, 1, 3]);
        let m = cache.segment_metrics(1, &[1.0; 4], false, false).unwrap();
        assert_eq!(m.voxels, 3 * 16);
        map.clear_label(1);
        cache.update(&map, Some((1.0, 1.0)), &values, None);
        assert!(cache.slices().is_empty());
        assert_eq!(cache.segment_metrics(1, &[1.0; 4], false, false), None);
    }

    #[test]
    fn a_new_spacing_or_labelmap_recomputes_everything() {
        let map = map_of(3);
        let mut cache = MetricsCache::default();
        let values = |_: usize| Some(frame(0.0));
        cache.update(&map, Some((1.0, 1.0)), &values, None);
        assert_eq!(cache.update(&map, Some((0.5, 0.5)), &values, None), 3);
        let m = cache.segment_metrics(1, &[1.0; 3], false, false).unwrap();
        // A 4 × 4 square of 0.5 mm pixels: its diagonal.
        assert!((m.long_axis_mm - 8.0f64.sqrt()).abs() < 1e-9);
        // A replaced labelmap: every slice has a new stamp.
        assert_eq!(cache.update(&map_of(3), Some((0.5, 0.5)), &values, None), 3);
        assert_eq!(cache.update(&map_of(2), Some((0.5, 0.5)), &values, None), 2);
        assert_eq!(cache.slices(), vec![0, 1]);
    }

    #[test]
    fn solid_component_follows_the_threshold() {
        let map = map_of(2);
        let mut cache = MetricsCache::default();
        let values = |k: usize| Some(frame(if k == 0 { 50.0 } else { -800.0 }));
        cache.update(&map, Some((1.0, 1.0)), &values, Some(-300.0));
        let m = cache.segment_metrics(1, &[1.0; 2], false, true).unwrap();
        assert_eq!(m.solid.map(|s| s.volume_mm3), Some(16.0));
    }

    #[test]
    fn a_time_budget_stops_between_slices_and_resumes() {
        let map = map_of(6);
        let mut cache = MetricsCache::default();
        let values = |_: usize| Some(frame(0.0));
        let calls = std::cell::Cell::new(0);
        let out_of_time = || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        };
        let (done_slices, finished) =
            cache.update_within(&map, Some((1.0, 1.0)), &values, None, &out_of_time);
        assert_eq!((done_slices, finished), (3, false));
        let (rest, finished) =
            cache.update_within(&map, Some((1.0, 1.0)), &values, None, &|| false);
        assert_eq!((rest, finished), (3, true));
    }

    #[test]
    fn a_spacing_is_usable_only_finite_and_positive() {
        assert_eq!(usable_spacing(0.7, 0.9), Some((0.7, 0.9)));
        assert_eq!(usable_spacing(0.0, 0.9), None);
        assert_eq!(usable_spacing(f64::NAN, 0.9), None);
        assert_eq!(usable_spacing(1.0, f64::INFINITY), None);
    }

    #[test]
    fn numbers_follow_the_language() {
        use crate::i18n::Lang;
        assert_eq!(number_text(1414.2, 0, true, Lang::Fr), "1\u{a0}414");
        assert_eq!(number_text(1414.2, 0, true, Lang::En), "1,414");
        assert_eq!(number_text(1414.2, 0, true, Lang::De), "1.414");
        assert_eq!(number_text(1414.25, 1, true, Lang::It), "1.414,3");
        assert_eq!(number_text(30.0, 1, false, Lang::Fr), "30,0");
        assert_eq!(number_text(30.0, 1, false, Lang::En), "30.0");
        assert_eq!(
            number_text(1_234_567.0, 0, true, Lang::Fr),
            "1\u{a0}234\u{a0}567"
        );
        assert_eq!(number_text(-1234.0, 0, true, Lang::En), "-1,234");
        assert_eq!(number_text(-0.04, 1, false, Lang::En), "0.0");
        assert_eq!(number_text(999.0, 0, true, Lang::En), "999");
    }

    #[test]
    fn the_summary_reads_as_the_panel_shows_it() {
        use crate::i18n::Lang;
        use oxideviewer_core::seg::metrics::{SegmentMetrics, ValueStats};
        let m = SegmentMetrics {
            voxels: 707,
            volume_mm3: 1414.0,
            long_axis_mm: 30.0,
            short_axis_mm: 30.0,
            mean_diameter_mm: 30.0,
            axis_slice: 45,
            components_on_axis_slice: 1,
            values: Some(ValueStats {
                mean: 1000.0,
                std_dev: 0.0,
                min: 1000.0,
                max: 1000.0,
            }),
            solid: None,
            in_pixels: false,
        };
        let s = summary(&m, "HU", true, Lang::Fr);
        assert_eq!(s.size, "1\u{a0}414 mm³");
        assert_eq!(s.axes, "Ø 30,0 mm (30,0 × 30,0)");
        assert_eq!(s.values.as_deref(), Some("1000 ± 0 HU"));
        let pending = SegmentMetrics {
            values: None,
            ..m.clone()
        };
        assert_eq!(
            summary(&pending, "HU", true, Lang::Fr).values.as_deref(),
            Some("valeurs en attente")
        );
        assert_eq!(
            summary(&pending, "HU", true, Lang::En).values.as_deref(),
            Some("values pending")
        );
        assert_eq!(summary(&pending, "", false, Lang::Fr).values, None);
        let pixels = SegmentMetrics {
            in_pixels: true,
            ..m
        };
        let s = summary(&pixels, "HU", true, Lang::Fr);
        assert_eq!(s.size, "707 voxels");
        assert_eq!(s.axes, "Ø 30,0 px (30,0 × 30,0)");
        assert_eq!(s.note.as_deref(), Some("en pixels"));
    }
}
