//! Browser-side series data: metadata, frame downloads in priority order and
//! a global frame cache bounded in bytes.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use futures::FutureExt;
use futures::future::{AbortHandle, LocalBoxFuture, Shared, abortable};
use leptos::prelude::*;
use leptos::task::spawn_local;
use oxideviewer_core::cache::ByteLru;
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::image::palette::{ColorPalette, PaletteSource};
use oxideviewer_core::image::{ImageFrame, ModalityLut, PixelData, VoiWindow, render_rgba};
use oxideviewer_core::loader::{FetchQueue, SlotState};
use oxideviewer_core::mpr::{
    GridScale, MprOrientation, PlaneGrid, Slab, SlabMode, combine_frames, index_of,
    lattice_slab_images, plane_geometry, plane_grid, preview_scale, slab_offsets,
    stack_slab_frames,
};
use oxideviewer_core::seg::{Labelmap, VoxelChange};
use oxideviewer_core::stack::{ImageStack, lacks_frame_offsets};
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::study::Photometric;
use oxideviewer_core::study::PixelModule;
use oxideviewer_core::volume::{
    MprPlane, Volume, reslice_labels_grid, reslice_stack_grid, write_plane_labels_grid,
};
use oxideviewer_core::wsi::{Pyramid, WsiError, crop_rgba, is_slide};
use oxideviewer_dicomweb::{DicomWebClient, DicomWebError, EncodedFrame};
use send_wrapper::SendWrapper;

use crate::decode_worker::{self, DecodeJob, DecodeTimes};
use crate::i18n::{tr, trf};
use crate::network;
use crate::segmentation::SegmentationState;
pub use crate::transcoding::FrameSyntax;
use crate::transcoding::{self, Fallback, Request, RequestFailure};
use crate::zones::ZoneLayerState;

/// Frames on each side of the displayed one that every shown series gets
/// before any series is prefetched further.
const NEAR_FRAMES: usize = 2;
/// Frames received and waiting for a decode worker beyond which they count
/// again against the requests: decoding then sets the pace, and the encoded
/// bytes must not pile up.
const DECODE_BACKLOG: usize = 8;
/// Pause before requesting again after a failed frame.
const RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
/// Tile requests of one slide in flight at most. Slide servers are often
/// rate-limited (the IDC proxy: ~11 tiles/s at 16 requests, ~8 tiles/s
/// and 3× the latency at 64): beyond this, requests only wait longer, and
/// the tiles of a region the user just zoomed to start later.
const SLIDE_MAX_IN_FLIGHT: usize = 16;
/// Budget of the frame cache shared by every series (`memory::Budgets::frame_cache`).
fn cache_budget_bytes() -> usize {
    crate::memory::budgets().frame_cache
}
/// Samples (frames × pixels) of a native slab combined at once; beyond, by rows, this many
/// samples per step of the main thread (measured, BF-04 task 0:
/// 11 frames of 512² take 3.1 ms in wasm).
const SLAB_BLOCK_SAMPLES: usize = 1 << 22;
/// Samples (pixels × planes) of an oblique MPR slab projected at once (`Volume::slab_plane`);
/// beyond, by rows, this many per step of the main thread (BF-04 task 0: about 5 ms in wasm, a
/// 20 mm slab of 700 × 429 pixels in 36 steps).
const OBLIQUE_SLAB_STEP_SAMPLES: usize = 1 << 18;
/// The same for a slab of an MPR plane on the volume's grid (a copy of voxels per sample, then
/// the combination).
const LATTICE_SLAB_STEP_SAMPLES: usize = 1 << 20;

/// A frame ready for display.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    /// Modality values (after rescale), empty for colour frames.
    pub values: Vec<f32>,
    /// RGBA pixels of colour frames.
    pub rgba: Option<Vec<u8>>,
    /// Pixel values of a `PALETTE COLOR` frame, before its table (the probe
    /// shows them beside the colour).
    pub indices: Option<Vec<i32>>,
    pub min: f32,
    pub max: f32,
}

impl DecodedFrame {
    pub fn from_image(frame: &ImageFrame, meta: &InstanceMeta) -> DecodedFrame {
        let photometric = meta
            .pixel
            .as_ref()
            .map(|p| p.photometric.clone())
            .unwrap_or(oxideviewer_core::study::Photometric::Rgb);
        DecodedFrame::from_decoded(frame, &photometric, &meta.modality_lut)
    }

    /// Display data of a frame whose samples have `photometric` interpretation.
    pub fn from_decoded(
        frame: &ImageFrame,
        photometric: &Photometric,
        lut: &ModalityLut,
    ) -> DecodedFrame {
        if let PixelData::Rgb8(_) = frame.data {
            let voi = VoiWindow::from_min_max(0.0, 255.0);
            let rgba = render_rgba(
                frame,
                lut,
                &voi,
                photometric,
                false,
                None,
                &oxideviewer_core::image::ColorAdjust::IDENTITY,
            );
            return DecodedFrame {
                width: frame.width,
                height: frame.height,
                values: Vec::new(),
                rgba: Some(rgba),
                indices: None,
                min: 0.0,
                max: 255.0,
            };
        }
        let values = frame.modality_values(lut);
        let (min, max) = values
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &v| {
                (lo.min(v), hi.max(v))
            });
        DecodedFrame {
            width: frame.width,
            height: frame.height,
            values,
            rgba: None,
            indices: None,
            min,
            max,
        }
    }

    /// RGBA pixels: grey frames through `voi` (`photometric` tells whether
    /// low values are white), colour frames as they are.
    pub fn to_rgba(&self, voi: &VoiWindow, photometric: &Photometric) -> Vec<u8> {
        if let Some(rgba) = &self.rgba {
            return rgba.clone();
        }
        let flip = *photometric == Photometric::Monochrome1;
        self.values
            .iter()
            .flat_map(|&v| {
                let x = voi.apply(f64::from(v));
                let g = ((if flip { 1.0 - x } else { x }) * 255.0).round() as u8;
                [g, g, g, 255]
            })
            .collect()
    }

    pub fn is_color(&self) -> bool {
        self.rgba.is_some()
    }

    /// The top-left `width × height` part (edge tiles of a slide are stored
    /// full size, the part beyond the slide is padding).
    pub fn cropped(self, width: u32, height: u32) -> DecodedFrame {
        let (w, h) = (width.min(self.width), height.min(self.height));
        if (w, h) == (self.width, self.height) {
            return self;
        }
        let rgba = self
            .rgba
            .as_ref()
            .map(|rgba| crop_rgba(rgba, self.width, self.height, w, h));
        let values = if self.values.is_empty() {
            Vec::new()
        } else {
            self.values
                .chunks_exact(self.width as usize)
                .take(h as usize)
                .flat_map(|row| row[..w as usize].iter().copied())
                .collect()
        };
        let indices = self.indices.as_ref().map(|v| {
            v.chunks_exact(self.width as usize)
                .take(h as usize)
                .flat_map(|row| row[..w as usize].iter().copied())
                .collect()
        });
        DecodedFrame {
            width: w,
            height: h,
            values,
            rgba,
            indices,
            ..self
        }
    }

    fn bytes(&self) -> usize {
        self.values.len() * 4
            + self.rgba.as_ref().map_or(0, Vec::len)
            + self.indices.as_ref().map_or(0, |v| v.len() * 4)
    }
}

type FrameKey = (String, usize);

struct FrameCache {
    lru: ByteLru<FrameKey, Arc<DecodedFrame>>,
    /// Stores by series UID, to tell them about evictions.
    stores: HashMap<String, Weak<Inner>>,
}

thread_local! {
    // wasm is single-threaded; Leptos contexts would require Send + Sync.
    static CACHE: RefCell<FrameCache> = RefCell::new(FrameCache {
        lru: ByteLru::new(cache_budget_bytes()),
        stores: HashMap::new(),
    });
}

/// Stack of a series, being loaded or loaded: thumbnails and stores share it.
type StackFuture = Shared<LocalBoxFuture<'static, Result<Arc<ImageStack>, String>>>;

thread_local! {
    static STACKS: RefCell<HashMap<(String, String), StackFuture>> = RefCell::new(HashMap::new());
}

/// The series' instances (WADO-RS metadata) as a stack, requested once for
/// the thumbnail and the viewports. A failure is forgotten, to retry later.
pub async fn series_stack(
    client: &DicomWebClient,
    study_uid: &str,
    series_uid: &str,
) -> Result<Arc<ImageStack>, String> {
    let key = (study_uid.to_owned(), series_uid.to_owned());
    let future = STACKS.with_borrow_mut(|stacks| {
        stacks
            .entry(key.clone())
            .or_insert_with(|| {
                let (client, study_uid, series_uid) =
                    (client.clone(), key.0.clone(), key.1.clone());
                async move {
                    let mut instances = client
                        .series_metadata(&study_uid, &series_uid)
                        .await
                        .map_err(|e| e.to_string())?;
                    network::detect_protocol(&client.config().wado_root);
                    complete_frame_offsets(&client, &study_uid, &series_uid, &mut instances).await;
                    complete_pet_private(&client, &mut instances).await;
                    Ok(Arc::new(ImageStack::from_series(instances)))
                }
                .boxed_local()
                .shared()
            })
            .clone()
    });
    let result = future.await;
    if result.is_err() {
        STACKS.with_borrow_mut(|stacks| stacks.remove(&key));
    }
    result
}

/// Fetches the private elements a PET's SUV is read from (Philips' SUV and
/// activity concentration factors, GE's scan time) that the metadata give
/// only by reference: a server that does not know their VR (Orthanc, on an
/// Implicit VR file) sends them as `UN` with a `BulkDataURI`, and without
/// them a Philips `CNTS` series has no SUV. Fetched once, from the first
/// instance, and put into every instance that references them (the series
/// is read with one factor, `PetInfo::from_instances`); a fetch that fails
/// leaves them out, said in the console.
async fn complete_pet_private(client: &DicomWebClient, instances: &mut [InstanceMeta]) {
    let Some(first) = instances.first() else {
        return;
    };
    if !oxideviewer_core::pet::is_pet(first) {
        return;
    }
    let wanted = oxideviewer_core::pet::private_bulk_elements(&first.raw);
    if wanted.is_empty() {
        return;
    }
    let fetched = futures::future::join_all(
        wanted
            .iter()
            .map(|(_, _, uri)| client.retrieve_bulk_data(uri)),
    )
    .await;
    for ((tag, vr, _), result) in wanted.into_iter().zip(fetched) {
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(e) => {
                web_sys::console::warn_1(
                    &format!("PET private element {tag}: bulk data unavailable: {e}").into(),
                );
                continue;
            }
        };
        for instance in instances.iter_mut() {
            if instance.raw.bulk_data_uri(tag).is_some()
                && !oxideviewer_core::pet::set_private_text(&mut instance.raw, tag, vr, &bytes)
            {
                web_sys::console::warn_1(
                    &format!("PET private element {tag}: its bulk data are not text").into(),
                );
                break;
            }
        }
    }
}

/// Replaces the RT Dose instances whose series metadata leave out the
/// placement of their frames (`lacks_frame_offsets`: Orthanc drops a Grid
/// Frame Offset Vector over 256 bytes from series metadata built from its
/// stored tags) by their own metadata, which the server reads from the file.
/// An instance whose metadata cannot be had stays as it was: its frames then
/// share one plane and the dose says it makes no volume.
async fn complete_frame_offsets(
    client: &DicomWebClient,
    study_uid: &str,
    series_uid: &str,
    instances: &mut [InstanceMeta],
) {
    let wanted: Vec<usize> = (0..instances.len())
        .filter(|&i| lacks_frame_offsets(&instances[i]))
        .collect();
    if wanted.is_empty() {
        return;
    }
    let fetched =
        futures::future::join_all(wanted.iter().map(|&i| {
            client.instance_metadata(study_uid, series_uid, &instances[i].sop_instance_uid)
        }))
        .await;
    for (i, result) in wanted.into_iter().zip(fetched) {
        match result {
            // Only the same instance, now complete, takes the place of the first.
            Ok(own)
                if own.sop_instance_uid == instances[i].sop_instance_uid
                    && !lacks_frame_offsets(&own) =>
            {
                instances[i] = own;
            }
            Ok(_) => web_sys::console::warn_1(
                &format!(
                    "RT Dose {}: the instance metadata do not place its frames either",
                    instances[i].sop_instance_uid
                )
                .into(),
            ),
            Err(e) => web_sys::console::warn_1(
                &format!(
                    "RT Dose {}: instance metadata unavailable: {e}",
                    instances[i].sop_instance_uid
                )
                .into(),
            ),
        }
    }
}

/// Whether `stack` is that of a video series: no frame, videos (BF-13,
/// `core::study::is_video_series`).
pub fn is_video_stack(stack: &ImageStack) -> bool {
    stack.is_empty() && !stack.videos.is_empty()
}

/// A whole slide: its pyramid and the instances its tiles refer to.
pub struct SlideData {
    pub pyramid: Pyramid,
    stack: Arc<ImageStack>,
    /// The stack's instances with those lacking tile positions replaced by
    /// their own metadata, when that was needed.
    replaced: Option<Vec<InstanceMeta>>,
}

impl SlideData {
    /// Instance `index` of those `pyramid` refers to.
    pub fn instance(&self, index: usize) -> &InstanceMeta {
        match &self.replaced {
            Some(instances) => &instances[index],
            None => &self.stack.instances[index],
        }
    }

    /// First instance, for the patient and study shown in the corners.
    pub fn first_instance(&self) -> Option<&InstanceMeta> {
        self.stack.instances.first()
    }
}

type SlideFuture = Shared<LocalBoxFuture<'static, Result<Option<Arc<SlideData>>, String>>>;

thread_local! {
    static SLIDES: RefCell<HashMap<(String, String), SlideFuture>> = RefCell::new(HashMap::new());
}

/// The series as a whole slide (`None` for any other series), built once
/// from the instances of `series_stack` — no second metadata request —
/// and shared by the thumbnail and the stores. Instances whose tile
/// positions are missing are asked for their own metadata.
pub async fn series_pyramid(
    client: &DicomWebClient,
    study_uid: &str,
    series_uid: &str,
) -> Result<Option<Arc<SlideData>>, String> {
    let key = (study_uid.to_owned(), series_uid.to_owned());
    let future = SLIDES.with_borrow_mut(|slides| {
        slides
            .entry(key.clone())
            .or_insert_with(|| {
                let (client, study_uid, series_uid) =
                    (client.clone(), key.0.clone(), key.1.clone());
                async move {
                    let stack = series_stack(&client, &study_uid, &series_uid).await?;
                    build_slide(&client, &study_uid, &series_uid, stack).await
                }
                .boxed_local()
                .shared()
            })
            .clone()
    });
    let result = future.await;
    if result.is_err() {
        SLIDES.with_borrow_mut(|slides| slides.remove(&key));
    }
    result
}

async fn build_slide(
    client: &DicomWebClient,
    study_uid: &str,
    series_uid: &str,
    stack: Arc<ImageStack>,
) -> Result<Option<Arc<SlideData>>, String> {
    if !is_slide(&stack.instances) {
        return Ok(None);
    }
    match Pyramid::from_instances(&stack.instances) {
        Ok(pyramid) => Ok(Some(Arc::new(SlideData {
            pyramid,
            stack,
            replaced: None,
        }))),
        Err(WsiError::MissingPositions(missing)) => {
            let mut instances = stack.instances.clone();
            for i in missing {
                let sop = instances[i].sop_instance_uid.clone();
                instances[i] = client
                    .instance_metadata(study_uid, series_uid, &sop)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            let pyramid = Pyramid::from_instances(&instances).map_err(|e| e.to_string())?;
            Ok(Some(Arc::new(SlideData {
                pyramid,
                stack,
                replaced: Some(instances),
            })))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Drops the stacks and slides kept for the series of study `study_uid`;
/// called when that study is closed (BF-06).
pub fn forget_study_stacks(study_uid: &str) {
    STACKS.with_borrow_mut(|stacks| stacks.retain(|(study, _), _| study != study_uid));
    SLIDES.with_borrow_mut(|slides| slides.retain(|(study, _), _| study != study_uid));
}

/// Drops the stacks kept by `series_stack` (and the slides of
/// `series_pyramid`); called when the viewer is left.
pub fn forget_series_stacks() {
    STACKS.with_borrow_mut(HashMap::clear);
    SLIDES.with_borrow_mut(HashMap::clear);
}

struct Inner {
    client: DicomWebClient,
    study_uid: String,
    series_uid: String,
    /// Reactive view of the stack, for components.
    stack: RwSignal<Option<Result<Arc<ImageStack>, String>>>,
    /// Same stack for download tasks, which may outlive the signals' owner.
    loaded_stack: RefCell<Option<Arc<ImageStack>>>,
    queue: RefCell<Option<FetchQueue>>,
    current: Cell<usize>,
    version: RwSignal<u64>,
    /// Frames that will never display, with the reason.
    failures: RefCell<HashMap<usize, String>>,
    /// Frames a report waits for (`set_report_frames`): requested first.
    report_frames: RefCell<Vec<usize>>,
    /// Set when the viewer is left: no more downloads are started.
    disposed: Cell<bool>,
    /// Segmentations drawn on this series (the first one is created with
    /// the stack), and the one being edited.
    segmentations: RwSignal<Vec<SegmentationState>>,
    active_segmentation: RwSignal<u32>,
    /// Owner of the store's signals: segmentations added later (from a click
    /// in a panel row, which re-renders) must outlive their creator.
    owner: Option<Owner>,
    /// Whether frames can be requested in their stored transfer syntax, and
    /// which one it is.
    stored_frames: FrameSyntax,
    /// Set for a store serving the reconstructed images of a volume (MPR).
    reslice: Option<Reslice>,
    priority: Cell<DownloadPriority>,
    /// Whether the series is a whole slide; `None` until its metadata is in.
    is_slide: RwSignal<Option<bool>>,
    /// Whether the series is a video series (every instance with pixels a
    /// video, BF-13): no frame is ever requested; `None` until its metadata
    /// is in.
    is_video: RwSignal<Option<bool>>,
    /// The slide, or why it cannot be shown; `None` for other series.
    slide: RwSignal<Option<Result<Arc<SlideData>, String>>>,
    /// Same slide for download tasks.
    loaded_slide: RefCell<Option<Arc<SlideData>>>,
    /// Tiles each viewport (by cell) wants, in download order.
    wanted: RefCell<BTreeMap<usize, Vec<usize>>>,
    /// Zones drawn on a slide (created with its pyramid).
    zones: RefCell<Option<ZoneLayerState>>,
    /// Requests of slide tiles in progress, to cancel those no viewport
    /// wants any more (a zoom or a pan elsewhere).
    tile_requests: RefCell<HashMap<usize, AbortHandle>>,
    /// Called with every frame decoded, before it goes into the cache
    /// (a PET volume copies it: see `fusion::PetVolumes`).
    frame_sink: RefCell<Option<FrameSink>>,
    /// The whole series is wanted (a PET volume being built): it may evict
    /// frames of other series like the active one.
    whole_series: Cell<bool>,
    /// Slab images (projections, BF-04) and those being combined.
    slabs: RefCell<SlabCache>,
    /// The slab each viewport (by cell) shows: its central frame, its key and its frames,
    /// nearest the central one first (`set_slab`).
    slab_wanted: RefCell<BTreeMap<usize, ShownSlab>>,
}

/// A slab a viewport shows: its central frame, its key and its frames, nearest the central
/// one first.
type ShownSlab = (usize, SlabKey, Vec<usize>);

/// A slab by value, as a key: its mode and the bits of its thickness.
pub type SlabKey = (SlabMode, u64);

/// The key of `slab`.
pub fn slab_key(slab: Slab) -> SlabKey {
    (slab.mode, slab.thickness_mm.to_bits())
}

/// Slab images of a series by (central frame, slab), and those being combined in steps.
struct SlabCache {
    lru: ByteLru<(usize, SlabKey), Arc<DecodedFrame>>,
    running: std::collections::HashSet<(usize, SlabKey)>,
}

impl SlabCache {
    fn new() -> SlabCache {
        SlabCache {
            lru: ByteLru::new(crate::memory::budgets().slab_cache),
            running: std::collections::HashSet::new(),
        }
    }
}

/// A slab image of a stack (BF-04), as `SeriesStore::slab_frame` gives it.
#[derive(Debug, Clone, PartialEq)]
pub enum SlabFrame {
    /// The projection of every frame of the slab (the frame itself for a slab of one).
    Ready(Arc<DecodedFrame>),
    /// Frames of the slab still missing (`ready` of `wanted` decoded), or all decoded and
    /// their projection being combined (`ready == wanted`): the central frame shows
    /// meanwhile, never a partial projection.
    Partial {
        central: Arc<DecodedFrame>,
        ready: usize,
        wanted: usize,
    },
    /// The central frame is not decoded yet.
    Pending,
}

/// Grey frames of one size combined by `mode` into one, its range over its values.
fn combined_frame(frames: &[&[f32]], mode: SlabMode, width: u32, height: u32) -> DecodedFrame {
    let mut values = vec![0.0f32; width as usize * height as usize];
    combine_frames(frames, mode, &mut values);
    with_range(values, width, height)
}

/// A grey frame of `values`, its range over the values that are not NaN.
fn with_range(values: Vec<f32>, width: u32, height: u32) -> DecodedFrame {
    let (min, max) = values
        .iter()
        .filter(|v| !v.is_nan())
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        });
    DecodedFrame {
        width,
        height,
        values,
        rgba: None,
        indices: None,
        min,
        max,
    }
}

/// A resliced grey image of `values`, its range over its values.
fn resliced_frame(values: Vec<f32>, width: u32, height: u32) -> DecodedFrame {
    let (min, max) = values
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &v| {
            (lo.min(v), hi.max(v))
        });
    DecodedFrame {
        width,
        height,
        values,
        rgba: None,
        indices: None,
        min,
        max,
    }
}

/// Rows combined per step of a slab of `frames` frames of `width` pixels (at least one).
fn slab_rows_per_step(frames: usize, width: u32) -> usize {
    (SLAB_BLOCK_SAMPLES / (frames.max(1) * (width as usize).max(1))).max(1)
}

/// The frames of a stack's queue to request now, at most `count`: those a report waits for
/// (`report`), then those of the slabs shown (`slab`, in their order, nearest each central
/// frame first; only in the pass near the shown frames, `within` given), then the missing
/// ones nearest `current` (within `within` of it, when given).
fn take_frames(
    queue: &mut FetchQueue,
    report: &[usize],
    slab: &[usize],
    current: usize,
    count: usize,
    within: Option<usize>,
) -> Vec<usize> {
    let mut batch = if report.is_empty() {
        Vec::new()
    } else {
        queue.take_listed(report, count)
    };
    if within.is_some() && !slab.is_empty() {
        let left = count - batch.len();
        batch.extend(queue.take_listed(slab, left));
    }
    let left = count - batch.len();
    batch.extend(queue.take_missing(current, left, within));
    batch
}

/// Receives the frames of a series as they are decoded: (index, frame).
pub type FrameSink = Rc<dyn Fn(usize, &DecodedFrame)>;

/// Main-thread time given at once to sending cached frames to a new sink.
const REPLAY_SLICE_MS: f64 = 10.0;

/// Order in which series get their frames, all sharing the requests allowed
/// towards their server (`network::frame_requests`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DownloadPriority {
    /// Shown in the active viewport.
    Active,
    /// Shown in the viewport of this index.
    Shown(usize),
    /// Opened earlier, shown nowhere now: prefetched with what is left.
    Hidden,
}

/// Reconstructed images of one MPR plane, computed on demand.
struct Reslice {
    volume: Arc<Volume>,
    plane: MprPlane,
    /// Store of the source series, whose segmentation is shown resliced.
    base: SeriesStore,
    /// Instance the synthetic instances of the stack are made from (the base's first).
    template: InstanceMeta,
    /// Orientation, grid and generation of the images served.
    view: RefCell<PlaneView>,
    /// Images of the current generation, by index.
    cache: RefCell<ByteLru<usize, Arc<DecodedFrame>>>,
    /// The oblique image being computed in steps, as (generation, index): one at a time.
    job: Cell<Option<(u64, usize)>>,
    /// Tracked copy of the generation, for what depends on the stack's geometry.
    generation: RwSignal<u64>,
    /// The orientation previewed while a rotation handle is dragged (BF-04 task 7) and the
    /// crosshair point its image passes through; `None` when the stack's images show.
    preview: RwSignal<Option<(MprOrientation, Vec3)>>,
    /// The previewed image, made at the first draw that asks for it.
    preview_image: RefCell<Option<MprPreview>>,
}

/// A turned MPR plane previewed while a rotation handle is dragged (BF-04 task 7): the image
/// through the crosshair of the plane under the dragged orientation, at a reduced resolution
/// (`mpr::preview_scale`) and without slab. The stack and its images do not change until the
/// handle is released.
#[derive(Debug, Clone)]
pub struct MprPreview {
    /// Index of the image along the plane's normal.
    pub index: usize,
    /// Geometry of the previewed image (pixels larger than the stack's).
    pub plane: ImagePlane,
    pub frame: Arc<DecodedFrame>,
    /// Unique per previewed image: its texture key (`FrameKey::variant`).
    pub generation: u64,
}

/// Pixels of an oblique image resampled per step of the main thread (BF-04 task 0: about
/// 4 ms in wasm): an image of at most this many is computed at once, a larger one by
/// `max(1, RESLICE_STEP_PIXELS / width)` rows per task.
const RESLICE_STEP_PIXELS: usize = 1 << 17;

thread_local! {
    /// Last generation given to a virtual MPR stack: unique across stores, so that a texture
    /// or a cached overlay of a store closed and opened again never stands for another image.
    static GENERATIONS: Cell<u64> = const { Cell::new(0) };
}

fn next_generation() -> u64 {
    GENERATIONS.with(|g| {
        let next = g.get() + 1;
        g.set(next);
        next
    })
}

/// Which images a virtual MPR store serves (BF-04): its orientation, the grid of its plane
/// under it (`mpr::plane_grid`) and the generation of its stack (0 for the identity's grid
/// at creation, then a new one each time the grid changes: it goes into every cache key of
/// its images, `FrameKey::variant`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlaneView {
    pub orientation: MprOrientation,
    pub grid: PlaneGrid,
    pub generation: u64,
}

impl PlaneView {
    /// The images of `plane` of `volume` under `orientation`.
    pub fn new(volume: &Volume, plane: MprPlane, orientation: MprOrientation) -> PlaneView {
        let grid = plane_grid(volume, &orientation, plane, GridScale::Full);
        let identity = plane_grid(volume, &MprOrientation::IDENTITY, plane, GridScale::Full);
        PlaneView {
            orientation,
            grid,
            generation: if grid == identity {
                0
            } else {
                next_generation()
            },
        }
    }

    /// Takes `orientation`; when its grid gives other images (`PlaneGrid::close_to`), the
    /// grid and a new generation too, and `true`: the stack must be made again.
    pub fn set_orientation(&mut self, volume: &Volume, orientation: MprOrientation) -> bool {
        let plane = self.grid.plane();
        let grid = plane_grid(volume, &orientation, plane, GridScale::Full);
        self.orientation = orientation;
        if grid.close_to(&self.grid) {
            return false;
        }
        self.grid = grid;
        self.generation = next_generation();
        true
    }

    /// The stack describing its images (`volume::reslice_stack_grid`).
    pub fn stack(&self, volume: &Volume, template: &InstanceMeta) -> ImageStack {
        reslice_stack_grid(volume, &self.grid, template, self.generation)
    }
}

/// Why a frame could not be obtained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// Network or server error: worth retrying.
    Transient(String),
    /// The bytes cannot be decoded: retrying would fail again.
    Permanent(String),
    /// A frame without local decoder whose transcoding failed with a 500
    /// (`error`): retried as a transient failure, and after its last
    /// attempt the server's `refusal` to transcode the series
    /// (`transcoding::FrameSyntax::given_up`).
    Refusable { error: String, refusal: String },
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Transient(e)
            | FetchError::Permanent(e)
            | FetchError::Refusable { error: e, .. } => f.write_str(e),
        }
    }
}

/// Loads one series and serves its decoded frames. Cheap to clone.
///
/// `SendWrapper` lets the store be captured by Leptos view closures, which
/// must be `Send`; wasm runs everything on one thread.
#[derive(Clone)]
pub struct SeriesStore(SendWrapper<Rc<Inner>>);

impl PartialEq for SeriesStore {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl SeriesStore {
    /// Starts loading the series metadata from its study, then its frames
    /// around the middle. Without a study (a series of no open study, BF-06:
    /// never the current study by default) the stack fails at once, with no
    /// request.
    pub fn load(
        client: DicomWebClient,
        study_uid: Option<String>,
        series_uid: String,
    ) -> SeriesStore {
        let known_study = study_uid.is_some();
        let inner = Rc::new(Inner {
            client,
            study_uid: study_uid.unwrap_or_default(),
            series_uid: series_uid.clone(),
            stack: RwSignal::new(None),
            loaded_stack: RefCell::new(None),
            queue: RefCell::new(None),
            current: Cell::new(0),
            version: RwSignal::new(0),
            failures: RefCell::new(HashMap::new()),
            report_frames: RefCell::new(Vec::new()),
            disposed: Cell::new(false),
            segmentations: RwSignal::new(Vec::new()),
            active_segmentation: RwSignal::new(0),
            owner: Owner::current(),
            stored_frames: FrameSyntax::default(),
            reslice: None,
            // Opened to be shown; the viewer sets the actual priority.
            priority: Cell::new(DownloadPriority::Shown(0)),
            is_slide: RwSignal::new(None),
            is_video: RwSignal::new(None),
            slide: RwSignal::new(None),
            loaded_slide: RefCell::new(None),
            wanted: RefCell::new(BTreeMap::new()),
            zones: RefCell::new(None),
            tile_requests: RefCell::new(HashMap::new()),
            frame_sink: RefCell::new(None),
            whole_series: Cell::new(false),
            slabs: RefCell::new(SlabCache::new()),
            slab_wanted: RefCell::new(BTreeMap::new()),
        });
        CACHE.with_borrow_mut(|c| c.stores.insert(series_uid, Rc::downgrade(&inner)));
        let store = SeriesStore(SendWrapper::new(inner));
        let loader = store.clone();
        spawn_local(async move {
            let inner = &loader.0;
            if !known_study {
                loader.publish(
                    Err(tr("série absente des études ouvertes").to_owned()),
                    None,
                );
                return;
            }
            let result = series_stack(&inner.client, &inner.study_uid, &inner.series_uid).await;
            let slide = match &result {
                Ok(stack) if is_slide(&stack.instances) => Some(
                    series_pyramid(&inner.client, &inner.study_uid, &inner.series_uid)
                        .await
                        .and_then(|s| s.ok_or_else(|| "lame sans niveau d'image".to_owned())),
                ),
                _ => None,
            };
            loader.publish(result, slide);
        });
        store
    }

    /// Publishes the metadata of the series once read: what it is (a slide,
    /// a video series) before the stack, then the stack, then the downloads.
    fn publish(
        &self,
        result: Result<Arc<ImageStack>, String>,
        slide: Option<Result<Arc<SlideData>, String>>,
    ) {
        self.publish_kind(&result, slide);
        self.0.stack.try_set(Some(result));
        self.pump();
    }

    /// What the series is, published before the stack: a cell must never
    /// mount the stack viewport for a slide (it would write the slices and a
    /// camera fitted to one tile into the shared view state) nor for a video
    /// series (no frame to show, none to request: no download queue).
    fn publish_kind(
        &self,
        result: &Result<Arc<ImageStack>, String>,
        slide: Option<Result<Arc<SlideData>, String>>,
    ) {
        let inner = &self.0;
        if let Ok(stack) = result {
            *inner.loaded_stack.borrow_mut() = Some(stack.clone());
        }
        let video = result.as_ref().is_ok_and(|s| is_video_stack(s));
        match slide {
            Some(slide) => {
                if let Ok(data) = &slide {
                    *inner.queue.borrow_mut() = Some(FetchQueue::new(data.pyramid.tile_count()));
                    *inner.loaded_slide.borrow_mut() = Some(data.clone());
                    // Signals of the zones outlive the cells that show them.
                    let zones = match &inner.owner {
                        Some(owner) => owner.with(ZoneLayerState::new),
                        None => ZoneLayerState::new(),
                    };
                    *inner.zones.borrow_mut() = Some(zones);
                }
                inner.is_video.try_set(Some(false));
                inner.is_slide.try_set(Some(true));
                inner.slide.try_set(Some(slide));
            }
            None if video => {
                inner.is_slide.try_set(Some(false));
                inner.is_video.try_set(Some(true));
            }
            None => {
                if let Ok(stack) = result {
                    inner.current.set(stack.len() / 2);
                    let mut queue = FetchQueue::new(stack.len());
                    queue.set_max_distance(prefetch_distance(stack));
                    // A volume may have asked for the series already.
                    queue.set_whole_series(inner.whole_series.get());
                    *inner.queue.borrow_mut() = Some(queue);
                    self.add_segmentation("Segmentation");
                }
                inner.is_video.try_set(Some(false));
                inner.is_slide.try_set(Some(false));
            }
        }
    }

    /// A store of the slide made of `instances` (whole slide microscopy),
    /// loaded, its zones ready, that downloads nothing (native tests).
    #[cfg(test)]
    pub(crate) fn slide_for_test(instances: Vec<InstanceMeta>) -> SeriesStore {
        let stack = Arc::new(ImageStack::from_series(instances));
        let pyramid = Pyramid::from_instances(&stack.instances).expect("a slide");
        let store = SeriesStore::loaded_for_test((*stack).clone());
        let slide = Arc::new(SlideData {
            pyramid,
            stack: stack.clone(),
            replaced: None,
        });
        store.publish_kind(&Ok(stack), Some(Ok(slide)));
        store
    }

    /// A store of `stack`, loaded, that downloads nothing (native tests).
    #[cfg(test)]
    pub(crate) fn loaded_for_test(stack: ImageStack) -> SeriesStore {
        let stack = Arc::new(stack);
        let series_uid = stack
            .instances
            .first()
            .or(stack.videos.first())
            .map(|m| m.series_uid.clone())
            .unwrap_or_default();
        let study_uid = stack
            .instances
            .first()
            .or(stack.videos.first())
            .map(|m| m.study_uid.clone())
            .unwrap_or_default();
        let inner = Rc::new(Inner {
            client: DicomWebClient::new(oxideviewer_dicomweb::DicomWebConfig::single_root(
                "http://localhost/dicom-web",
            )),
            study_uid,
            series_uid,
            stack: RwSignal::new(Some(Ok(stack.clone()))),
            loaded_stack: RefCell::new(Some(stack)),
            queue: RefCell::new(None),
            current: Cell::new(0),
            version: RwSignal::new(0),
            failures: RefCell::new(HashMap::new()),
            report_frames: RefCell::new(Vec::new()),
            disposed: Cell::new(false),
            segmentations: RwSignal::new(Vec::new()),
            active_segmentation: RwSignal::new(0),
            owner: None,
            stored_frames: FrameSyntax::default(),
            reslice: None,
            priority: Cell::new(DownloadPriority::Hidden),
            is_slide: RwSignal::new(Some(false)),
            is_video: RwSignal::new(Some(false)),
            slide: RwSignal::new(None),
            loaded_slide: RefCell::new(None),
            wanted: RefCell::new(BTreeMap::new()),
            zones: RefCell::new(None),
            tile_requests: RefCell::new(HashMap::new()),
            frame_sink: RefCell::new(None),
            whole_series: Cell::new(false),
            slabs: RefCell::new(SlabCache::new()),
            slab_wanted: RefCell::new(BTreeMap::new()),
        });
        SeriesStore(SendWrapper::new(inner))
    }

    /// A store serving the `plane` images of `volume` turned by `orientation`, built from
    /// `base` (whose stack must be loaded). Its series UID is `mpr:<plane>:<base>`.
    pub fn reslice(
        base: &SeriesStore,
        volume: Arc<Volume>,
        plane: MprPlane,
        orientation: MprOrientation,
    ) -> Option<SeriesStore> {
        let stack = base.stack()?.ok()?;
        let template = stack.instances.first()?.clone();
        let view = PlaneView::new(&volume, plane, orientation);
        let resliced = Arc::new(view.stack(&volume, &template));
        let generation = view.generation;
        let inner = Rc::new(Inner {
            client: base.0.client.clone(),
            study_uid: base.0.study_uid.clone(),
            series_uid: format!("mpr:{plane:?}:{}", base.0.series_uid),
            stack: RwSignal::new(Some(Ok(resliced.clone()))),
            loaded_stack: RefCell::new(Some(resliced)),
            queue: RefCell::new(None),
            current: Cell::new(0),
            version: RwSignal::new(0),
            failures: RefCell::new(HashMap::new()),
            report_frames: RefCell::new(Vec::new()),
            disposed: Cell::new(false),
            segmentations: RwSignal::new(Vec::new()),
            active_segmentation: RwSignal::new(0),
            owner: None,
            stored_frames: FrameSyntax::default(),
            reslice: Some(Reslice {
                volume,
                plane,
                base: base.clone(),
                template,
                view: RefCell::new(view),
                cache: RefCell::new(ByteLru::new(crate::memory::budgets().reslice_cache)),
                job: Cell::new(None),
                generation: RwSignal::new(generation),
                preview: RwSignal::new(None),
                preview_image: RefCell::new(None),
            }),
            priority: Cell::new(DownloadPriority::Hidden),
            is_slide: RwSignal::new(Some(false)),
            is_video: RwSignal::new(Some(false)),
            slide: RwSignal::new(None),
            loaded_slide: RefCell::new(None),
            wanted: RefCell::new(BTreeMap::new()),
            zones: RefCell::new(None),
            tile_requests: RefCell::new(HashMap::new()),
            frame_sink: RefCell::new(None),
            whole_series: Cell::new(false),
            slabs: RefCell::new(SlabCache::new()),
            slab_wanted: RefCell::new(BTreeMap::new()),
        });
        Some(SeriesStore(SendWrapper::new(inner)))
    }

    /// Plane, volume and current grid of an MPR store (untracked: see `mpr_generation`).
    pub fn mpr(&self) -> Option<(MprPlane, Arc<Volume>, PlaneGrid)> {
        self.0
            .reslice
            .as_ref()
            .map(|r| (r.plane, r.volume.clone(), r.view.borrow().grid))
    }

    /// Orientation of an MPR store's images (`None` for an acquired series). Untracked.
    pub fn mpr_orientation(&self) -> Option<MprOrientation> {
        self.0.reslice.as_ref().map(|r| r.view.borrow().orientation)
    }

    /// Generation of an MPR store's stack (`PlaneView`), 0 for an acquired series. Tracked:
    /// it changes with the geometry of its images.
    pub fn mpr_generation(&self) -> u64 {
        self.0.reslice.as_ref().map_or(0, |r| r.generation.get())
    }

    /// The same, untracked (draws, event handlers).
    pub fn mpr_generation_untracked(&self) -> u64 {
        self.0
            .reslice
            .as_ref()
            .map_or(0, |r| r.view.borrow().generation)
    }

    /// Angle of an MPR store's plane with its plane at the identity, in degrees
    /// (`MprOrientation::angle_from_identity_deg`), that of the previewed orientation while a
    /// handle is dragged (tracked); `None` for an acquired series.
    pub fn oblique_deg(&self) -> Option<f64> {
        let r = self.0.reslice.as_ref()?;
        let orientation = r
            .preview
            .with(|p| p.map(|(o, _)| o))
            .unwrap_or_else(|| r.view.borrow().orientation);
        Some(orientation.angle_from_identity_deg(&r.volume, r.plane))
    }

    /// Whether an MPR store's plane is at its orientation of origin (its grid is that of the
    /// identity). Untracked.
    pub fn mpr_at_identity(&self) -> bool {
        self.0.reslice.as_ref().is_some_and(|r| {
            let identity = plane_grid(
                &r.volume,
                &MprOrientation::IDENTITY,
                r.plane,
                GridScale::Full,
            );
            r.view.borrow().grid.close_to(&identity)
        })
    }

    /// Previews an MPR store's plane under `preview` (an orientation being dragged, and the
    /// crosshair point; BF-04 task 7), or stops (`None`): the viewports draw `mpr_preview`
    /// instead of the stack's image, which stays as it is. Nothing when the orientation keeps
    /// the plane's grid (the view the handle turns in), nor for an acquired series.
    pub fn set_preview(&self, preview: Option<(MprOrientation, Vec3)>) {
        let Some(r) = &self.0.reslice else {
            return;
        };
        let preview = preview.filter(|(o, _)| {
            let grid = plane_grid(&r.volume, o, r.plane, GridScale::Full);
            !grid.close_to(&r.view.borrow().grid)
        });
        if r.preview.with_untracked(|p| *p == preview) {
            return;
        }
        *r.preview_image.borrow_mut() = None;
        r.preview.try_set(preview);
        self.0.version.try_update(|v| *v += 1);
    }

    /// Whether an MPR store shows a preview (`set_preview`). Tracked.
    pub fn mpr_previewing(&self) -> bool {
        self.0
            .reslice
            .as_ref()
            .is_some_and(|r| r.preview.with(Option::is_some))
    }

    /// The previewed image of an MPR store, made on the first call after `set_preview`
    /// (at most `PREVIEW_MAX_PIXELS` pixels: at once). Untracked.
    pub fn mpr_preview(&self) -> Option<MprPreview> {
        let r = self.0.reslice.as_ref()?;
        let (orientation, point) = r.preview.try_get_untracked().flatten()?;
        if let Some(image) = r.preview_image.borrow().clone() {
            return Some(image);
        }
        let scale = preview_scale(&r.volume, &orientation, r.plane);
        let grid = plane_grid(&r.volume, &orientation, r.plane, scale);
        let count = grid.count(&r.volume);
        if count == 0 {
            return None;
        }
        let index = index_of(&r.volume, &grid, point).unwrap_or_else(|| {
            // The crosshair beyond the plane's images: the nearer end.
            let distance = |i: usize| {
                let p = plane_geometry(&r.volume, &grid, i, None);
                (point - p.position).dot(p.normal()).abs()
            };
            if distance(count - 1) < distance(0) {
                count - 1
            } else {
                0
            }
        });
        let (values, width, height) = r.volume.reslice_grid(&grid, index);
        let image = MprPreview {
            index,
            plane: plane_geometry(&r.volume, &grid, index, None),
            frame: Arc::new(resliced_frame(values, width, height)),
            generation: next_generation(),
        };
        *r.preview_image.borrow_mut() = Some(image.clone());
        Some(image)
    }

    /// Turns an MPR store's plane by `orientation` (BF-04): when that changes its grid
    /// (`PlaneView::set_orientation`), its stack is made again (`reslice_stack_grid`, new
    /// generation), its images and slabs forgotten, and the viewports redraw; `true` then.
    /// Nothing for an acquired series.
    pub fn set_orientation(&self, orientation: MprOrientation) -> bool {
        let Some(r) = &self.0.reslice else {
            return false;
        };
        if !r.view.borrow_mut().set_orientation(&r.volume, orientation) {
            return false;
        }
        let (stack, generation) = {
            let view = r.view.borrow();
            (
                Arc::new(view.stack(&r.volume, &r.template)),
                view.generation,
            )
        };
        r.cache.borrow_mut().clear();
        r.job.set(None);
        *self.0.loaded_stack.borrow_mut() = Some(stack.clone());
        *self.0.slabs.borrow_mut() = SlabCache::new();
        // The slabs shown keep their place until the viewports set them again; their frames
        // are those of the new stack.
        let shown: Vec<(usize, ShownSlab)> = self
            .0
            .slab_wanted
            .borrow()
            .iter()
            .map(|(cell, entry)| (*cell, entry.clone()))
            .collect();
        for (cell, (index, key, _)) in shown {
            let frames = Slab::new(key.0, f64::from_bits(key.1))
                .map(|slab| self.slab_frames(index, slab))
                .unwrap_or_default();
            self.0
                .slab_wanted
                .borrow_mut()
                .insert(cell, (index, key, frames));
        }
        self.0.stack.try_set(Some(Ok(stack)));
        r.generation.try_set(generation);
        self.0.version.try_update(|v| *v += 1);
        true
    }

    /// Whether image `index` of an MPR store is being computed (an oblique image larger than
    /// `RESLICE_STEP_PIXELS`): the viewport keeps the image it shows until it is in.
    pub fn frame_pending(&self, index: usize) -> bool {
        self.0.reslice.as_ref().is_some_and(|r| {
            let generation = r.view.borrow().generation;
            r.job.get() == Some((generation, index)) || {
                // Asked for but not started: another image's job runs.
                r.job.get().is_some() && !r.cache.borrow().contains(&index)
            }
        })
    }

    /// Whether the decoded series does not fit in the frame cache (`false`
    /// while the metadata loads).
    pub fn larger_than_cache(&self) -> bool {
        self.0
            .loaded_stack
            .borrow()
            .as_deref()
            .is_some_and(larger_than_cache)
    }

    /// Modality values of every frame, if all are in the cache.
    pub fn all_frames(&self) -> Option<Vec<Arc<DecodedFrame>>> {
        let stack = self.0.loaded_stack.borrow().clone()?;
        (0..stack.len()).map(|i| self.frame(i)).collect()
    }

    pub fn study_uid(&self) -> &str {
        &self.0.study_uid
    }

    pub fn series_uid(&self) -> &str {
        &self.0.series_uid
    }

    /// `None` while the metadata loads.
    pub fn stack(&self) -> Option<Result<Arc<ImageStack>, String>> {
        self.0.stack.get()
    }

    /// The same, untracked (effects that must not follow it, event handlers).
    pub fn stack_untracked(&self) -> Option<Result<Arc<ImageStack>, String>> {
        self.0.stack.try_get_untracked().flatten()
    }

    /// Whether the series is a whole slide, `None` while its metadata loads.
    /// Tracked.
    pub fn is_slide(&self) -> Option<bool> {
        self.0.is_slide.get()
    }

    /// Whether the series is a video series (BF-13: every instance with
    /// pixels a video), `None` while its metadata loads; published before
    /// the stack. Tracked.
    pub fn is_video(&self) -> Option<bool> {
        self.0.is_video.get()
    }

    /// The videos of the series (all its instances for a video series,
    /// those set apart from the stack of a mixed one), once its metadata is
    /// in; untracked.
    pub fn videos(&self) -> Vec<InstanceMeta> {
        self.0
            .loaded_stack
            .borrow()
            .as_ref()
            .map(|s| s.videos.clone())
            .unwrap_or_default()
    }

    /// The slide of a slide series, or why it cannot be shown; `None` for
    /// other series and while loading. Tracked.
    pub fn slide(&self) -> Option<Result<Arc<SlideData>, String>> {
        self.0.slide.get()
    }

    /// Zones drawn on a slide; `None` for other series and while loading.
    pub fn zones(&self) -> Option<ZoneLayerState> {
        self.0.zones.borrow().clone()
    }

    /// The slide, untracked (for event handlers and tasks).
    pub fn slide_data(&self) -> Option<Arc<SlideData>> {
        self.0.loaded_slide.borrow().clone()
    }

    /// Replaces the tiles viewport `cell` wants (in download order) and
    /// starts what can be.
    pub fn set_wanted_tiles(&self, cell: usize, tiles: Vec<usize>) {
        let changed = self.0.wanted.borrow().get(&cell) != Some(&tiles);
        if changed {
            self.0.wanted.borrow_mut().insert(cell, tiles);
            self.cancel_unwanted_tiles();
            self.pump();
        }
    }

    /// Viewport `cell` no longer shows this slide.
    pub fn clear_wanted_tiles(&self, cell: usize) {
        if self.0.wanted.borrow_mut().remove(&cell).is_some() {
            self.cancel_unwanted_tiles();
            self.pump();
        }
    }

    /// Cancels the tile requests still waiting for their bytes that no
    /// viewport wants now: on a slow server, the tiles of the region the
    /// user zoomed to start at once instead of after them. A tile whose
    /// bytes arrived is decoded anyway.
    fn cancel_unwanted_tiles(&self) {
        let wanted: std::collections::HashSet<usize> = self.merged_wanted().into_iter().collect();
        let mut queue = self.0.queue.borrow_mut();
        let Some(queue) = queue.as_mut() else { return };
        self.0.tile_requests.borrow_mut().retain(|&id, handle| {
            let waiting = queue.state(id) == Some(SlotState::InFlight);
            if waiting && !wanted.contains(&id) {
                handle.abort();
                // Back to missing: requested again if wanted later.
                queue.mark_evicted(id);
                return false;
            }
            true
        });
    }

    /// Decoded tile `id` of a slide, if in the cache (cut at the slide's edge).
    pub fn tile(&self, id: usize) -> Option<Arc<DecodedFrame>> {
        self.frame(id)
    }

    /// How many of `ids` are in the cache.
    pub fn tiles_loaded(&self, ids: &[usize]) -> usize {
        let uid = &self.0.series_uid;
        CACHE.with_borrow(|c| {
            ids.iter()
                .filter(|&&id| c.lru.contains(&(uid.clone(), id)))
                .count()
        })
    }

    /// Tiles wanted by every viewport, by cell then in each cell's order,
    /// without duplicates.
    fn merged_wanted(&self) -> Vec<usize> {
        let wanted = self.0.wanted.borrow();
        let mut seen = std::collections::HashSet::new();
        wanted
            .values()
            .flatten()
            .copied()
            .filter(|id| seen.insert(*id))
            .collect()
    }

    /// Incremented whenever a frame arrives; read it to redraw on arrival.
    pub fn version(&self) -> u64 {
        self.0.version.get()
    }

    /// Decoded frame `index`, if in the cache. An MPR store reslices its images on demand
    /// (`Volume::reslice_grid`): at once on a lattice grid or for an oblique image of at most
    /// `RESLICE_STEP_PIXELS`, else by rows in tasks, one image at a time (`None` meanwhile,
    /// `frame_pending`; the viewports redraw once it is in).
    pub fn frame(&self, index: usize) -> Option<Arc<DecodedFrame>> {
        if let Some(r) = &self.0.reslice {
            if let Some(frame) = r.cache.borrow_mut().get(&index) {
                return Some(frame.clone());
            }
            let (grid, generation) = {
                let view = r.view.borrow();
                (view.grid, view.generation)
            };
            if index >= grid.count(&r.volume) {
                return None;
            }
            let (width, height) = grid.size(&r.volume);
            let pixels = width as usize * height as usize;
            if grid.is_lattice() || pixels <= RESLICE_STEP_PIXELS {
                let (values, width, height) = r.volume.reslice_grid(&grid, index);
                let frame = Arc::new(resliced_frame(values, width, height));
                r.cache
                    .borrow_mut()
                    .insert(index, frame.clone(), frame.bytes());
                return Some(frame);
            }
            if r.job.get().is_none() {
                r.job.set(Some((generation, index)));
                self.reslice_in_steps(grid, generation, index);
            }
            return None;
        }
        let key = (self.0.series_uid.clone(), index);
        CACHE.with_borrow_mut(|c| c.lru.get(&key).cloned())
    }

    /// Decoded frame `index` now, for a user action that cannot wait (a report's ROI
    /// statistics): as `frame`, but an oblique image of an MPR store that `frame` would
    /// compute in steps is resliced at once (one image: ≈ 50 ms in wasm for 700 × 1198 px,
    /// task 6 of BF-04) and kept. An acquired series' frame only if in the cache.
    pub fn frame_now(&self, index: usize) -> Option<Arc<DecodedFrame>> {
        let Some(r) = &self.0.reslice else {
            return self.frame(index);
        };
        if let Some(frame) = r.cache.borrow_mut().get(&index) {
            return Some(frame.clone());
        }
        let grid = r.view.borrow().grid;
        if index >= grid.count(&r.volume) {
            return None;
        }
        let (values, width, height) = r.volume.reslice_grid(&grid, index);
        let frame = Arc::new(resliced_frame(values, width, height));
        r.cache
            .borrow_mut()
            .insert(index, frame.clone(), frame.bytes());
        Some(frame)
    }

    /// Computes oblique image `index` of `grid` (generation `generation`) by rows,
    /// `RESLICE_STEP_PIXELS` per task, into the store's images; stops when the store's
    /// generation changes or the viewer is left. The viewports redraw once it is in.
    fn reslice_in_steps(&self, grid: PlaneGrid, generation: u64, index: usize) {
        let store = self.clone();
        spawn_local(async move {
            let Some(r) = store.0.reslice.as_ref() else {
                return;
            };
            let current = || r.job.get() == Some((generation, index)) && !store.0.disposed.get();
            let (width, height) = grid.size(&r.volume);
            let w = width as usize;
            let step = (RESLICE_STEP_PIXELS / w.max(1)).max(1) as u32;
            let mut values = vec![0.0f32; w * height as usize];
            let mut start = 0u32;
            while start < height {
                crate::pages::viewer::yield_now().await;
                if !current() {
                    return;
                }
                let end = (start + step).min(height);
                let rows = &mut values[start as usize * w..end as usize * w];
                r.volume.reslice_grid_rows(&grid, index, start..end, rows);
                start = end;
            }
            if !current() {
                return;
            }
            r.job.set(None);
            let frame = Arc::new(resliced_frame(values, width, height));
            r.cache
                .borrow_mut()
                .insert(index, frame.clone(), frame.bytes());
            store.0.version.try_update(|v| *v += 1);
        });
    }

    /// Frames of the slab `slab` about frame `index` (`mpr::stack_slab_frames`; on an MPR
    /// plane of the volume's lattice, the images `Volume::slab_plane` combines,
    /// `mpr::lattice_slab_images`), nearest the central one first; empty while the metadata
    /// loads.
    pub fn slab_frames(&self, index: usize, slab: Slab) -> Vec<usize> {
        let Some(stack) = self.0.loaded_stack.borrow().clone() else {
            return Vec::new();
        };
        let lattice = self.0.reslice.as_ref().and_then(|r| {
            let grid = r.view.borrow().grid;
            grid.is_lattice().then(|| {
                let count = grid.count(&r.volume).min(stack.len());
                lattice_slab_images(index, count, grid.step(&r.volume), slab.thickness_mm)
            })
        });
        let mut frames = lattice.unwrap_or_else(|| stack_slab_frames(&stack, index, slab));
        frames.sort_by_key(|&i| (i.abs_diff(index), i));
        frames
    }

    /// The slab viewport `cell` shows (central frame, slab), `None` for a thin image: its
    /// frames are requested before the others (`schedule_downloads`), and a combination in
    /// progress that no viewport shows any more stops.
    pub fn set_slab(&self, cell: usize, shown: Option<(usize, Slab)>) {
        let entry =
            shown.map(|(index, slab)| (index, slab_key(slab), self.slab_frames(index, slab)));
        let changed = self.0.slab_wanted.borrow().get(&cell) != entry.as_ref();
        if !changed {
            return;
        }
        match entry {
            Some(entry) => self.0.slab_wanted.borrow_mut().insert(cell, entry),
            None => self.0.slab_wanted.borrow_mut().remove(&cell),
        };
        self.pump();
    }

    /// Frames of the slabs the viewports show, cell after cell, without duplicates.
    fn slab_list(&self) -> Vec<usize> {
        let wanted = self.0.slab_wanted.borrow();
        let mut seen = std::collections::HashSet::new();
        wanted
            .values()
            .flat_map(|(_, _, frames)| frames.iter().copied())
            .filter(|i| seen.insert(*i))
            .collect()
    }

    /// Whether a viewport shows the slab `key` about frame `index`.
    fn slab_shown(&self, index: usize, key: SlabKey) -> bool {
        self.0
            .slab_wanted
            .borrow()
            .values()
            .any(|(i, k, _)| *i == index && *k == key)
    }

    /// Frame `index` seen through `slab` (BF-04): the frames of the slab
    /// (`slab_frames`) combined by its mode (`mpr::combine_frames`, modality values), kept
    /// in a cache of `SLAB_CACHE_BYTES`. While frames of the slab are missing, the central
    /// frame and how many are ready; once all are decoded, the combination is made at once
    /// up to `SLAB_BLOCK_SAMPLES` samples, otherwise by rows in steps of that many samples
    /// chained as tasks (the central frame meanwhile, `ready == wanted`). A slab of one
    /// frame, or of colour frames, is the frame itself. An MPR plane's slab is projected from
    /// the volume (`mpr_slab_frame`).
    pub fn slab_frame(&self, index: usize, slab: Slab) -> SlabFrame {
        let key = (index, slab_key(slab));
        if let Some(frame) = self.0.slabs.borrow_mut().lru.get(&key) {
            return SlabFrame::Ready(frame.clone());
        }
        if let Some(r) = &self.0.reslice {
            return self.mpr_slab_frame(r, key, slab);
        }
        let Some(central) = self.frame(index) else {
            return SlabFrame::Pending;
        };
        let frames = self.slab_frames(index, slab);
        if frames.len() < 2 || central.is_color() {
            return SlabFrame::Ready(central);
        }
        let decoded: Vec<Arc<DecodedFrame>> = frames
            .iter()
            .filter_map(|&i| self.frame(i))
            .filter(|f| f.width == central.width && f.height == central.height && !f.is_color())
            .collect();
        let (ready, wanted) = (decoded.len(), frames.len());
        if ready < wanted {
            return SlabFrame::Partial {
                central,
                ready,
                wanted,
            };
        }
        let (width, height) = (central.width, central.height);
        let samples = wanted * width as usize * height as usize;
        if samples <= SLAB_BLOCK_SAMPLES {
            let values: Vec<&[f32]> = decoded.iter().map(|f| f.values.as_slice()).collect();
            let frame = Arc::new(combined_frame(&values, slab.mode, width, height));
            self.0
                .slabs
                .borrow_mut()
                .lru
                .insert(key, frame.clone(), frame.bytes());
            return SlabFrame::Ready(frame);
        }
        if self.0.slabs.borrow_mut().running.insert(key) {
            self.combine_in_steps(key, slab.mode, decoded);
        }
        SlabFrame::Partial {
            central,
            ready,
            wanted,
        }
    }

    /// Image `key.0` of an MPR store seen through `slab` (BF-04 task 8): `Volume::slab_plane`
    /// on the store's grid (on the volume's grid, its whole images within the slab, exact; on
    /// an oblique one, trilinear planes at its step, samples outside the volume left out), at
    /// once up to `OBLIQUE_SLAB_STEP_SAMPLES` / `LATTICE_SLAB_STEP_SAMPLES` samples, else by
    /// rows in steps of that many (`mpr_slab_in_steps`), the central image meanwhile
    /// (`Partial` with every plane ready: « épaisseur en calcul »), `Pending` while that one is
    /// being computed too. A slab of fewer than two images is the image itself.
    fn mpr_slab_frame(&self, r: &Reslice, key: (usize, SlabKey), slab: Slab) -> SlabFrame {
        let index = key.0;
        let wanted = self.slab_frames(index, slab).len();
        let central = self.frame(index);
        if wanted < 2 {
            return central.map_or(SlabFrame::Pending, SlabFrame::Ready);
        }
        let (grid, generation) = {
            let view = r.view.borrow();
            (view.grid, view.generation)
        };
        // The images combined on the lattice, the trilinear planes on an oblique grid.
        let planes = if grid.is_lattice() {
            wanted
        } else {
            slab_offsets(slab.thickness_mm, grid.step(&r.volume)).len()
        }
        .max(1);
        let block = if grid.is_lattice() {
            LATTICE_SLAB_STEP_SAMPLES
        } else {
            OBLIQUE_SLAB_STEP_SAMPLES
        };
        let samples = grid.pixels(&r.volume).saturating_mul(planes as u64);
        if samples <= block as u64 {
            let (width, height) = grid.size(&r.volume);
            let values = r.volume.slab_plane(&grid, index, slab);
            if values.len() != width as usize * height as usize {
                return central.map_or(SlabFrame::Pending, SlabFrame::Ready);
            }
            let frame = Arc::new(with_range(values, width, height));
            self.0
                .slabs
                .borrow_mut()
                .lru
                .insert(key, frame.clone(), frame.bytes());
            return SlabFrame::Ready(frame);
        }
        if self.0.slabs.borrow_mut().running.insert(key) {
            self.mpr_slab_in_steps(key, grid, generation, slab, block / planes);
        }
        match central {
            Some(central) => SlabFrame::Partial {
                central,
                ready: wanted,
                wanted,
            },
            None => SlabFrame::Pending,
        }
    }

    /// Projects image `key.0` of `grid` (generation `generation`) through `slab` by rows,
    /// `pixels_per_step` pixels per task (`yield_now` between them), into the slab cache under
    /// `key`; the viewports redraw once it is in. Stops when the store's generation changes,
    /// no viewport shows that slab any more or the viewer is left.
    fn mpr_slab_in_steps(
        &self,
        key: (usize, SlabKey),
        grid: PlaneGrid,
        generation: u64,
        slab: Slab,
        pixels_per_step: usize,
    ) {
        let store = self.clone();
        spawn_local(async move {
            let Some(r) = store.0.reslice.as_ref() else {
                return;
            };
            let current = || r.view.borrow().generation == generation && !store.0.disposed.get();
            let (width, height) = grid.size(&r.volume);
            let w = width as usize;
            let step = (pixels_per_step / w.max(1)).max(1) as u32;
            let mut values = vec![0.0f32; w * height as usize];
            let mut start = 0u32;
            let finished = loop {
                if !current() {
                    break false;
                }
                let end = (start + step).min(height);
                let rows = &mut values[start as usize * w..end as usize * w];
                if !r
                    .volume
                    .slab_plane_rows(&grid, key.0, slab, start..end, rows)
                {
                    break false;
                }
                start = end;
                if start >= height {
                    break true;
                }
                crate::pages::viewer::yield_now().await;
                if !store.slab_shown(key.0, key.1) {
                    break false;
                }
            };
            // A new orientation made a new cache: this job is not in it.
            if !current() {
                return;
            }
            let inner = &store.0;
            inner.slabs.borrow_mut().running.remove(&key);
            if finished {
                let frame = with_range(values, width, height);
                let bytes = frame.bytes();
                inner
                    .slabs
                    .borrow_mut()
                    .lru
                    .insert(key, Arc::new(frame), bytes);
                inner.version.try_update(|v| *v += 1);
            }
        });
    }

    /// Combines `frames` (decoded, of one size) by rows, `SLAB_BLOCK_SAMPLES` samples per
    /// task (`yield_now` between them), into the slab cache under `key`; the viewports redraw once it is in
    /// (`version`). Stops when no viewport shows that slab any more.
    fn combine_in_steps(
        &self,
        key: (usize, SlabKey),
        mode: SlabMode,
        frames: Vec<Arc<DecodedFrame>>,
    ) {
        let store = self.clone();
        spawn_local(async move {
            let (width, height) = (frames[0].width, frames[0].height);
            let w = width as usize;
            let step = slab_rows_per_step(frames.len(), width);
            let mut values = vec![0.0f32; w * height as usize];
            let mut start = 0;
            let finished = loop {
                let end = (start + step).min(height as usize);
                let rows: Vec<&[f32]> = frames
                    .iter()
                    .map(|f| &f.values[start * w..end * w])
                    .collect();
                combine_frames(&rows, mode, &mut values[start * w..end * w]);
                start = end;
                if start >= height as usize {
                    break true;
                }
                crate::pages::viewer::yield_now().await;
                if store.0.disposed.get() || !store.slab_shown(key.0, key.1) {
                    break false;
                }
            };
            let inner = &store.0;
            inner.slabs.borrow_mut().running.remove(&key);
            if finished {
                let frame = with_range(values, width, height);
                let bytes = frame.bytes();
                inner
                    .slabs
                    .borrow_mut()
                    .lru
                    .insert(key, Arc::new(frame), bytes);
                inner.version.try_update(|v| *v += 1);
            }
        });
    }

    /// Re-prioritises downloads around `index`.
    pub fn set_current(&self, index: usize) {
        self.0.current.set(index);
        self.pump();
    }

    /// Sends every frame decoded from now on to `sink`, and the frames
    /// already in the cache, `REPLAY_SLICE_MS` of the main thread at a time
    /// (the 800 cached slices of a CT took one task of ~1 s to go into its
    /// 3D volume); `None` stops, an unfinished replay too. A frame decoded
    /// while the replay runs may reach the sink twice (live, then from the
    /// cache): a sink must ignore repeats, as `OverlayVolumes` does.
    pub fn set_frame_sink(&self, sink: Option<FrameSink>) {
        *self.0.frame_sink.borrow_mut() = sink.clone();
        let (Some(sink), Some(stack)) = (sink, self.0.loaded_stack.borrow().clone()) else {
            return;
        };
        let store = self.clone();
        spawn_local(async move {
            let mut index = 0;
            while index < stack.len() {
                let start = js_sys::Date::now();
                while index < stack.len() && js_sys::Date::now() - start < REPLAY_SLICE_MS {
                    // A newer sink, or none, ends this replay.
                    let current = store.0.frame_sink.borrow().clone();
                    if store.0.disposed.get() || !current.is_some_and(|c| Rc::ptr_eq(&c, &sink)) {
                        return;
                    }
                    if let Some(frame) = store.frame(index) {
                        sink(index, &frame);
                        store.mark_delivered(index);
                    }
                    index += 1;
                }
                if index < stack.len() {
                    crate::pages::viewer::sleep(0).await;
                }
            }
        });
    }

    /// Prefetches only frames `range` (one instance of the series, e.g. an
    /// RT Dose grid); `None`: all of them.
    pub fn set_frame_range(&self, range: Option<std::ops::Range<usize>>) {
        if let Some(queue) = self.0.queue.borrow_mut().as_mut() {
            queue.restrict(range);
        }
        self.pump();
    }

    /// Whether the whole series is wanted (its frames copied by the sink
    /// as they arrive): every frame is downloaded whatever the cache holds,
    /// each once (`FetchQueue::set_whole_series`), and it may evict frames
    /// of other series meanwhile (see `schedule_downloads`).
    pub fn set_whole_series(&self, whole: bool) {
        if self.0.whole_series.replace(whole) != whole {
            if let Some(queue) = self.0.queue.borrow_mut().as_mut() {
                queue.set_whole_series(whole);
            }
            self.pump();
        }
    }

    /// Frame `index` reached the sink: not downloaded again for it.
    fn mark_delivered(&self, index: usize) {
        if let Some(queue) = self.0.queue.borrow_mut().as_mut() {
            queue.mark_delivered(index);
        }
    }

    /// The frames given up are downloaded again (a volume that needs them is
    /// asked for again); returns how many.
    pub fn retry_failed_frames(&self) -> usize {
        let count = match self.0.queue.borrow_mut().as_mut() {
            Some(queue) => queue.retry_failed(),
            None => 0,
        };
        self.0.failures.borrow_mut().clear();
        if count > 0 {
            self.0.version.try_update(|v| *v += 1);
            self.pump();
        }
        count
    }

    /// Frames that will never display.
    pub fn failure_count(&self) -> usize {
        self.0.failures.borrow().len()
    }

    /// Frames a report needs the values of (the slices of the segments it
    /// measures): downloaded before any other of the series, again if they
    /// were evicted; empty when nothing waits.
    pub fn set_report_frames(&self, frames: Vec<usize>) {
        *self.0.report_frames.borrow_mut() = frames;
        self.pump();
    }

    /// Where this series' frames come among those of the other series.
    pub fn set_download_priority(&self, priority: DownloadPriority) {
        if self.0.priority.replace(priority) != priority {
            self.pump();
        }
    }

    /// Segmentation being edited on this series, once its metadata is
    /// loaded. Tracked.
    pub fn segmentation(&self) -> Option<SegmentationState> {
        let active = self.0.active_segmentation.get();
        self.0
            .segmentations
            .with(|list| list.iter().find(|s| s.id() == active).cloned())
    }

    /// Every segmentation of this series, bottom to top. Tracked.
    pub fn segmentations(&self) -> Vec<SegmentationState> {
        self.0.segmentations.get()
    }

    /// Every segmentation of this series, bottom to top. Tracked; `None`
    /// once the store's signals are gone (its study closed).
    pub fn try_segmentations(&self) -> Option<Vec<SegmentationState>> {
        self.0.segmentations.try_get()
    }

    /// Every segmentation of this series, bottom to top. Untracked; empty
    /// once the store's signals are gone.
    pub fn segmentations_untracked(&self) -> Vec<SegmentationState> {
        self.0.segmentations.try_get_untracked().unwrap_or_default()
    }

    /// Identifier of the segmentation being edited.
    pub fn active_segmentation(&self) -> RwSignal<u32> {
        self.0.active_segmentation
    }

    /// Adds an empty segmentation on top of the others and makes it the
    /// edited one. `None` until the stack is known, or for a reconstruction.
    pub fn add_segmentation(&self, name: &str) -> Option<SegmentationState> {
        if self.0.reslice.is_some() || self.0.is_slide.get_untracked() == Some(true) {
            return None;
        }
        let stack = self.0.loaded_stack.borrow().clone()?;
        let pixel = stack.instances.first()?.pixel.as_ref()?;
        let (cols, rows) = (usize::from(pixel.columns), usize::from(pixel.rows));
        let create = || SegmentationState::named(name, cols, rows, stack.len());
        let seg = match &self.0.owner {
            Some(owner) => owner.with(create),
            None => create(),
        };
        // Its first segment takes a colour no other segmentation starts with.
        let layers = self.0.segmentations.with_untracked(Vec::len);
        if layers > 0 {
            let color = oxideviewer_core::seg::Segment::new((layers + 1).min(255) as u8).color;
            seg.update_segment(1, |s| s.color = color);
        }
        self.0.segmentations.update(|list| list.push(seg.clone()));
        self.0.active_segmentation.set(seg.id());
        Some(seg)
    }

    /// Adds a read-only segmentation (a SEG loaded to be looked at) on top
    /// of the others; the edited one stays edited.
    pub fn add_read_only_segmentation(&self, name: &str) -> Option<SegmentationState> {
        let edited = self.0.active_segmentation.get_untracked();
        let seg = self.add_segmentation(name)?;
        seg.read_only().set(true);
        self.0.active_segmentation.set(edited);
        if self.edited_segmentation_untracked().is_none() {
            self.add_segmentation("Segmentation");
        }
        Some(seg)
    }

    /// Makes `seg`, a segmentation of this series, editable and the edited
    /// one; an empty segmentation edited until then is removed. A layer
    /// loaded read only from a SEG takes a derivation of itself as it is
    /// (`SegmentationState::make_editable`, BF-30 decision 6).
    pub fn edit_segmentation(&self, seg: &SegmentationState) {
        let previous = self.edited_segmentation_untracked();
        seg.make_editable();
        self.0.active_segmentation.set(seg.id());
        if let Some(previous) = previous.filter(|p| p != seg && !p.has_content()) {
            self.remove_segmentation(previous.id());
        }
    }

    /// The edited segmentation if it exists and is not read only.
    fn edited_segmentation_untracked(&self) -> Option<SegmentationState> {
        let active = self.0.active_segmentation.get_untracked();
        self.0.segmentations.with_untracked(|list| {
            list.iter()
                .find(|s| s.id() == active && !s.read_only().get_untracked())
                .cloned()
        })
    }

    /// Removes a segmentation; the last editable one is replaced by an empty
    /// one.
    pub fn remove_segmentation(&self, id: u32) {
        self.0
            .segmentations
            .update(|list| list.retain(|s| s.id() != id));
        let first = self.0.segmentations.with_untracked(|list| {
            list.iter()
                .find(|s| !s.read_only().get_untracked())
                .map(SegmentationState::id)
        });
        match first {
            None => {
                self.add_segmentation("Segmentation");
            }
            Some(first) if self.0.active_segmentation.get_untracked() == id => {
                self.0.active_segmentation.set(first);
            }
            Some(_) => {}
        }
    }

    /// Segmentations drawn over this store's images: its own shown ones, or
    /// for an MPR plane the source series' ones, resliced. Tracked.
    pub fn shown_segmentations(&self) -> Vec<SegmentationState> {
        let all = match &self.0.reslice {
            Some(r) => r.base.segmentations(),
            None => self.segmentations(),
        };
        all.into_iter().filter(|s| s.shown().get()).collect()
    }

    /// Owner of the store's signals (none for an MPR plane's store): what
    /// must live as long as the series' segmentations is created under it.
    pub fn owner(&self) -> Option<Owner> {
        self.0.owner.clone()
    }

    /// The store of the acquired series: itself, or for an MPR plane the
    /// series it was reconstructed from (whose segmentations are edited).
    pub fn source_store(&self) -> SeriesStore {
        match &self.0.reslice {
            Some(r) => r.base.clone(),
            None => self.clone(),
        }
    }

    /// Where the points of this series lie: its frame of reference, or the
    /// series itself when it has none (an MPR plane: those of its source
    /// series); `None` while its metadata loads. Untracked.
    pub fn patient_space(&self) -> Option<String> {
        let source = self.source_store();
        let stack = source.0.loaded_stack.borrow().clone()?;
        let frame = stack.instances.first()?.frame_of_reference_uid.clone();
        Some(frame.unwrap_or_else(|| source.series_uid().to_owned()))
    }

    /// Labels of MPR image `index` from `seg`, as a one-slice labelmap that
    /// painting tools can work on; `None` for an acquired series.
    pub fn plane_labelmap(&self, seg: &SegmentationState, index: usize) -> Option<Labelmap> {
        let r = self.0.reslice.as_ref()?;
        let (w, h) = r.view.borrow().grid.size(&r.volume);
        let labels = self.labels(seg, index)?;
        let mut map = Labelmap::new(w as usize, h as usize, 1);
        map.replace_slice(0, &labels);
        Some(map)
    }

    /// Writes labels of MPR image `index` back into `map` (the source series' labelmap,
    /// `volume::write_plane_labels_grid` on the store's grid: nearest voxels on an oblique
    /// plane); returns the voxels changed, each once.
    pub fn write_plane(&self, map: &mut Labelmap, index: usize, labels: &[u8]) -> Vec<VoxelChange> {
        match &self.0.reslice {
            Some(r) => {
                let grid = r.view.borrow().grid;
                write_plane_labels_grid(map, &r.volume, &grid, index, labels)
            }
            None => Vec::new(),
        }
    }

    /// Labels of image `index` of an MPR store from labelmap `map` of its source series
    /// (`volume::reslice_labels_grid`); `None` when it does not match the volume.
    fn resliced_labels(&self, r: &Reslice, map: &Labelmap, index: usize) -> Option<Vec<u8>> {
        let v = &r.volume;
        let grid = r.view.borrow().grid;
        ((map.cols, map.rows, map.slices) == (v.cols, v.rows, v.slices) && index < grid.count(v))
            .then(|| reslice_labels_grid(map, v, &grid, index))
    }

    /// Labels of image `index` from `seg` (see `shown_segmentations`), one per
    /// pixel; `None` when the labelmap does not match the images.
    pub fn labels(&self, seg: &SegmentationState, index: usize) -> Option<Vec<u8>> {
        seg.with_labelmap(|map| match &self.0.reslice {
            Some(r) => self.resliced_labels(r, map, index),
            None => (index < map.slices).then(|| map.slice(index).to_vec()),
        })
    }

    /// Fractions of slice `index` of a fractional segmentation
    /// (`fraction × 255` of each pixel in its segment, resliced like the
    /// labels in an MPR plane); `None` for a binary one.
    pub fn fractions(&self, seg: &SegmentationState, index: usize) -> Option<Vec<u8>> {
        seg.with_fractions(|map| {
            let map = map?;
            match &self.0.reslice {
                Some(r) => self.resliced_labels(r, map, index),
                None => (index < map.slices).then(|| map.slice(index).to_vec()),
            }
        })
    }

    /// How the frames come, for `data-frames`: `stored` (decoded here),
    /// `transcoded` (by the server), `refused` (the server refused to
    /// transcode: as stored, those without local decoder fail), empty
    /// until known (`FrameSyntax::label`).
    pub fn frames_label(&self) -> &'static str {
        self.0.stored_frames.label()
    }

    /// The transfer syntax the series is stored in, as the server said
    /// when its first frame was requested in it; `None` until then.
    pub fn stored_syntax(&self) -> Option<String> {
        self.0.stored_frames.syntax.borrow().clone()
    }

    /// What decoding the frames of this series cost in the workers so far
    /// (`?debug=1`).
    pub fn decode_times(&self) -> DecodeTimes {
        self.0.stored_frames.times.borrow().clone()
    }

    /// Why the server transcodes the frames of this series, while it does
    /// (not after it refused to: see `refusal`).
    pub fn fallback(&self) -> Option<Fallback> {
        if self.0.stored_frames.refused.borrow().is_some() {
            return None;
        }
        self.0.stored_frames.fallback.borrow().clone()
    }

    /// Why the frames of this series without local decoder do not
    /// display: the server refused to transcode them (the others do).
    pub fn refusal(&self) -> Option<String> {
        self.0.stored_frames.refused.borrow().clone()
    }

    /// Why frame `index` cannot be displayed, if it failed for good.
    pub fn failure(&self, index: usize) -> Option<String> {
        self.0.failures.borrow().get(&index).cloned()
    }

    /// Stops starting downloads; called when the viewer is left.
    pub fn dispose(&self) {
        self.0.disposed.set(true);
    }

    /// Whether the viewer holding this store was left: its signals may be
    /// disposed, so work resumed after an `await` must stop (it is set by
    /// the workspace's cleanup, before its reactive nodes are disposed).
    pub fn is_disposed(&self) -> bool {
        self.0.disposed.get()
    }

    pub fn loaded_count(&self) -> usize {
        if let Some(r) = &self.0.reslice {
            return r.view.borrow().grid.count(&r.volume);
        }
        self.0.queue.borrow().as_ref().map_or(0, FetchQueue::loaded)
    }

    /// Frames settled and frames to download while the series loads, `(0, 0)`
    /// while its metadata loads; `None` once done, for an MPR store or when
    /// the metadata failed. Tracked.
    pub fn progress(&self) -> Option<(usize, usize)> {
        if self.0.reslice.is_some() {
            return None;
        }
        match self.0.stack.get() {
            None => return Some((0, 0)),
            Some(Err(_)) => return None,
            Some(Ok(_)) => {}
        }
        self.0.version.get();
        if self.0.loaded_slide.borrow().is_some() {
            // A pyramid has no overall count: the tiles the viewports want.
            let wanted = self.merged_wanted();
            let queue = self.0.queue.borrow();
            let queue = queue.as_ref()?;
            let settled = wanted
                .iter()
                .filter(|&&id| {
                    matches!(queue.state(id), Some(SlotState::Loaded | SlotState::Failed))
                })
                .count();
            return (settled < wanted.len()).then_some((settled, wanted.len()));
        }
        let (settled, total) = self
            .0
            .queue
            .borrow()
            .as_ref()?
            .progress(self.0.current.get());
        (settled < total).then_some((settled, total))
    }

    /// Cache bytes of one decoded frame of this series, estimated from its
    /// first instance (from the base level's tiles for a slide).
    fn frame_bytes(&self) -> usize {
        if let Some(slide) = self.0.loaded_slide.borrow().as_ref() {
            // Base level tiles (a thumbnail or a label may come first).
            let base = &slide.pyramid.levels[0];
            return (base.tile_width as usize * base.tile_height as usize * 4).max(1);
        }
        let stack = self.0.loaded_stack.borrow();
        stack
            .as_deref()
            .and_then(decoded_frame_bytes)
            .unwrap_or(1)
            .max(1)
    }

    /// Starts the downloads the server of this series allows now.
    fn pump(&self) {
        if self.0.reslice.is_none() {
            schedule_downloads(&self.0.client.config().wado_root);
        }
    }

    async fn fetch(&self, index: usize) {
        let inner = &self.0;
        let slide = inner.loaded_slide.borrow().clone();
        let Some(stack) = inner.loaded_stack.borrow().clone() else {
            return;
        };
        // Instance and frame holding `index`, and for a slide tile the part
        // within the slide.
        let (meta, frame_number, keep) = match &slide {
            Some(slide) => {
                let (Some(tile), Some((level, col, row))) =
                    (slide.pyramid.tile_ref(index), slide.pyramid.locate(index))
                else {
                    return;
                };
                let rect = slide.pyramid.levels[level].tile_rect(col, row);
                (
                    slide.instance(tile.instance),
                    tile.frame,
                    Some((rect.width, rect.height)),
                )
            }
            None => {
                let frame_ref = stack.frames[index];
                (&stack.instances[frame_ref.instance], frame_ref.frame, None)
            }
        };
        // The request is over once the bytes are in: the next one may start
        // while this frame decodes.
        let received = || {
            if let Some(queue) = inner.queue.borrow_mut().as_mut() {
                queue.mark_received(index);
            }
            self.pump();
        };
        let decoded = retrieve_frame(
            &inner.client,
            &inner.study_uid,
            &inner.series_uid,
            meta,
            frame_number,
            &inner.stored_frames,
            &received,
        )
        .await
        .map(|frame| match keep {
            Some((w, h)) => frame.cropped(w, h),
            None => frame,
        });
        if inner.disposed.get() {
            return;
        }
        match decoded {
            Ok(frame) => {
                let sink = inner.frame_sink.borrow().clone();
                if let Some(sink) = sink {
                    sink(index, &frame);
                    // Ignored if the sink was released meanwhile (its volume done).
                    self.mark_delivered(index);
                }
                let bytes = frame.bytes();
                let key = (inner.series_uid.clone(), index);
                let evicted = CACHE.with_borrow_mut(|c| c.lru.insert(key, Arc::new(frame), bytes));
                if let Some(queue) = inner.queue.borrow_mut().as_mut() {
                    queue.mark_loaded(index);
                }
                notify_evicted(evicted.into_iter().map(|(key, _)| key));
                inner.version.try_update(|v| *v += 1);
                self.pump();
            }
            Err(FetchError::Permanent(e)) => {
                leptos::logging::warn!("frame {index} of {}: {e}", inner.series_uid);
                if let Some(queue) = inner.queue.borrow_mut().as_mut() {
                    queue.mark_failed_permanently(index);
                }
                inner.failures.borrow_mut().insert(index, e);
                inner.version.try_update(|v| *v += 1);
                self.pump();
            }
            Err(e @ (FetchError::Transient(_) | FetchError::Refusable { .. })) => {
                leptos::logging::warn!("frame {index} of {}: {e}", inner.series_uid);
                let given_up = match inner.queue.borrow_mut().as_mut() {
                    Some(queue) => {
                        queue.mark_failed(index);
                        queue.state(index) == Some(SlotState::Failed)
                    }
                    None => false,
                };
                // The last attempt: the frame will never display (and a
                // repeated 500 to its transcoding refuses the series).
                if given_up {
                    let shown = inner.stored_frames.given_up(e);
                    inner.failures.borrow_mut().insert(index, shown);
                }
                // May have been the last attempt: the progress changed.
                inner.version.try_update(|v| *v += 1);
                // Give a struggling server a moment before retrying.
                let store = self.clone();
                set_timeout(move || store.pump(), RETRY_DELAY);
            }
        }
    }
}

/// Starts frame downloads from the server of `root` while its budget
/// (`network::frame_requests`) allows: first the frames near the displayed
/// one in every shown series, active viewport first, then the rest of each
/// series in the same order, series shown nowhere last.
///
/// Beyond the frames near the displayed ones, only the active series may
/// evict frames from the cache (its own window fits in it, see
/// `prefetch_distance`); the others fill the room left. Otherwise series
/// larger than the cache together would evict each other's frames and
/// download them again forever. A series whose frames are copied as they
/// arrive (a PET, dose or 3D volume being built, `set_whole_series`) may
/// evict too: it does not need its frames to stay. Its queue then asks for
/// every frame, beyond the prefetch distance, and not again for a frame
/// the copy already has (`FetchQueue::take_missing`).
fn schedule_downloads(root: &str) {
    let mut stores: Vec<SeriesStore> = CACHE.with_borrow(|c| {
        c.stores
            .values()
            .filter_map(Weak::upgrade)
            .map(|inner| SeriesStore(SendWrapper::new(inner)))
            .collect()
    });
    // A store left behind keeps its requests, but no longer counts.
    stores.retain(|s| {
        !s.0.disposed.get() && s.0.queue.borrow().is_some() && s.0.client.config().wado_root == root
    });
    stores.sort_by(|a, b| {
        (a.0.priority.get(), &a.0.series_uid).cmp(&(b.0.priority.get(), &b.0.series_uid))
    });
    let (mut in_flight, mut decoding, mut pending_bytes) = (0, 0, 0);
    for s in &stores {
        if let Some(queue) = s.0.queue.borrow().as_ref() {
            in_flight += queue.in_flight();
            decoding += queue.decoding();
            pending_bytes += (queue.in_flight() + queue.decoding()) * s.frame_bytes();
        }
    }
    let busy = in_flight + decoding.saturating_sub(DECODE_BACKLOG);
    let mut free = network::frame_requests(root).saturating_sub(busy);
    let used = CACHE.with_borrow(|c| c.lru.used_bytes());
    let mut room = cache_budget_bytes().saturating_sub(used + pending_bytes);
    let near = stores
        .iter()
        .filter(|s| s.0.priority.get() != DownloadPriority::Hidden)
        .map(|s| (s, Some(NEAR_FRAMES)));
    let rest = stores.iter().map(|s| (s, None));
    for (store, within) in near.chain(rest) {
        if free == 0 {
            break;
        }
        let frame_bytes = store.frame_bytes();
        let count = if within.is_some()
            || store.0.priority.get() == DownloadPriority::Active
            || store.0.whole_series.get()
        {
            free
        } else {
            free.min(room / frame_bytes)
        };
        let slide = store.0.loaded_slide.borrow().is_some();
        if slide && within.is_none() {
            // A slide only gets the tiles its viewports want (near pass).
            continue;
        }
        let wanted = if slide {
            store.merged_wanted()
        } else {
            Vec::new()
        };
        let batch = match store.0.queue.borrow_mut().as_mut() {
            Some(queue) if slide => {
                let room = SLIDE_MAX_IN_FLIGHT.saturating_sub(queue.in_flight());
                queue.take_listed(&wanted, count.min(room))
            }
            Some(queue) => {
                // What a report waits for first, then the slabs shown, then
                // around the shown slice.
                let listed = store.0.report_frames.borrow();
                let slab = store.slab_list();
                let current = store.0.current.get();
                take_frames(queue, &listed, &slab, current, count, within)
            }
            None => continue,
        };
        free -= batch.len();
        room = room.saturating_sub(batch.len() * frame_bytes);
        for index in batch {
            let store = store.clone();
            if slide {
                // Cancellable: see `cancel_unwanted_tiles`.
                let (request, handle) = abortable({
                    let store = store.clone();
                    async move { store.fetch(index).await }
                });
                store.0.tile_requests.borrow_mut().insert(index, handle);
                spawn_local(async move {
                    let _ = request.await;
                    store.0.tile_requests.borrow_mut().remove(&index);
                });
            } else {
                spawn_local(async move { store.fetch(index).await });
            }
        }
    }
}

/// A palette being fetched or fetched, by its `BulkDataURI`s: the frames of
/// an instance and its thumbnail share one download.
type PaletteFuture = Shared<LocalBoxFuture<'static, Result<Arc<ColorPalette>, FetchError>>>;

thread_local! {
    static PALETTES: RefCell<HashMap<String, PaletteFuture>> = RefCell::new(HashMap::new());
}

/// The colour table of a `PALETTE COLOR` instance (`None` for any other
/// image): from its metadata, or fetched once from the server. A table
/// that cannot be read or fetched is the instance's failure, said in the
/// cell; a failed download is forgotten, to retry.
pub async fn instance_palette(
    client: &DicomWebClient,
    meta: &InstanceMeta,
) -> Result<Option<Arc<ColorPalette>>, FetchError> {
    let unreadable = |e: String| trf("Table de couleurs illisible : {e}", &[("e", e)]);
    let bulk = match &meta.palette {
        PaletteSource::None => return Ok(None),
        PaletteSource::Inline(p) => return Ok(Some(Arc::clone(p))),
        PaletteSource::Invalid(e) => return Err(FetchError::Permanent(unreadable(e.clone()))),
        PaletteSource::Bulk(bulk) => bulk.clone(),
    };
    let key = bulk
        .uris
        .iter()
        .map(|(uri, _)| uri.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let future = PALETTES.with_borrow_mut(|palettes| {
        palettes
            .entry(key.clone())
            .or_insert_with(|| {
                let client = client.clone();
                async move {
                    let mut data: [Vec<u8>; 3] = Default::default();
                    for (slot, (uri, _)) in data.iter_mut().zip(&bulk.uris) {
                        *slot = client
                            .retrieve_bulk_data(uri)
                            .await
                            .map_err(|e| FetchError::Transient(unreadable(e.to_string())))?;
                    }
                    bulk.palette(data)
                        .map(Arc::new)
                        .map_err(|e| FetchError::Permanent(unreadable(e.to_string())))
                }
                .boxed_local()
                .shared()
            })
            .clone()
    });
    let result = future.await;
    if matches!(result, Err(FetchError::Transient(_))) {
        PALETTES.with_borrow_mut(|palettes| palettes.remove(&key));
    }
    result.map(Some)
}

/// Pixel Data fetched through its `BulkDataURI`, by URI: the frames of a
/// multi-frame instance share one download.
type PixelDataFuture = Shared<LocalBoxFuture<'static, Result<Arc<Vec<u8>>, FetchError>>>;

thread_local! {
    static PIXEL_DATA: RefCell<Vec<(String, PixelDataFuture)>> = const { RefCell::new(Vec::new()) };
}

/// Instances whose Pixel Data stays at hand for their next frames.
const PIXEL_DATA_KEPT: usize = 4;

/// Frame `frame` (1-based) of a natively stored instance, cut out of its
/// whole Pixel Data fetched from the metadata's `BulkDataURI`, for servers
/// that cannot cut native 4:2:2 frames themselves.
async fn native_frame_from_bulk(
    client: &DicomWebClient,
    meta: &InstanceMeta,
    pixel: &PixelModule,
    frame: u32,
) -> Result<Vec<u8>, FetchError> {
    let uri = meta
        .raw
        .bulk_data_uri(dicom_dictionary_std::tags::PIXEL_DATA)
        .ok_or_else(|| FetchError::Permanent("frames refusées, pas de BulkDataURI".into()))?
        .to_owned();
    let future = PIXEL_DATA.with_borrow_mut(|kept| {
        if let Some((_, f)) = kept.iter().find(|(u, _)| *u == uri) {
            return f.clone();
        }
        let f = {
            let (client, uri) = (client.clone(), uri.clone());
            async move {
                client
                    .retrieve_bulk_data(&uri)
                    .await
                    .map(Arc::new)
                    .map_err(|e| FetchError::Transient(e.to_string()))
            }
            .boxed_local()
            .shared()
        };
        kept.push((uri.clone(), f.clone()));
        if kept.len() > PIXEL_DATA_KEPT {
            drop(kept.remove(0));
        }
        f
    });
    let result = future.await;
    if result.is_err() {
        PIXEL_DATA.with_borrow_mut(|kept| kept.retain(|(u, _)| *u != uri));
    }
    let bytes = result?;
    let len = oxideviewer_core::image::frame_byte_len(pixel)
        .ok_or_else(|| FetchError::Permanent("frame trop grande".into()))?;
    let start = (frame.saturating_sub(1) as usize).saturating_mul(len);
    bytes
        .get(start..start.saturating_add(len))
        .map(<[u8]>::to_vec)
        .ok_or_else(|| {
            FetchError::Permanent(format!("Pixel Data trop court pour la frame {frame}"))
        })
}

/// Frame `frame` (1-based) of `meta`, decoded in a worker, by the rules of
/// `transcoding::fetch_frame`: requested in its stored transfer syntax and
/// decoded here, or transcoded by the server to Explicit VR Little Endian
/// once a frame of the series had no local codec (`syntax` records it and
/// why, for the whole series); after the server refused to transcode
/// (`transcoding::transcoding_status`), asked as stored again, and failed
/// at once when it has no local decoder. `received` is called when the
/// bytes have arrived, before decoding.
pub async fn retrieve_frame(
    client: &DicomWebClient,
    study_uid: &str,
    series_uid: &str,
    meta: &InstanceMeta,
    frame: u32,
    syntax: &FrameSyntax,
    received: &dyn Fn(),
) -> Result<DecodedFrame, FetchError> {
    let pixel = meta
        .pixel
        .as_ref()
        .ok_or(FetchError::Permanent("pas de module pixel".into()))?;
    // The table first: a palette image is never decoded without it.
    let palette = instance_palette(client, meta).await?;
    // The instance's own syntax when its metadata say (0008,3002 or IDC's
    // 0002,0010).
    let meta_syntax = meta.stored_syntax();
    let request = async |asked: Request| -> Result<EncodedFrame, RequestFailure> {
        let requested = client
            .retrieve_encoded_frames(
                study_uid,
                series_uid,
                &meta.sop_instance_uid,
                &[frame],
                asked == Request::Stored,
            )
            .await;
        let mut frames = match requested {
            Ok(frames) => frames,
            // Orthanc refuses the frames of a native 4:2:2 instance (its
            // frame index counts 3 bytes per pixel): its Pixel Data, then.
            Err(DicomWebError::Status { status, .. })
                if (400..500).contains(&status)
                    && pixel.samples_per_pixel == 3
                    && pixel.photometric.is_422() =>
            {
                let data = native_frame_from_bulk(client, meta, pixel, frame)
                    .await
                    .map_err(RequestFailure::Other)?;
                vec![EncodedFrame {
                    transfer_syntax: Some(
                        oxideviewer_core::image::codec::ts::EXPLICIT_LE.to_owned(),
                    ),
                    data,
                }]
            }
            Err(e @ DicomWebError::Status { status, .. }) => {
                return Err(RequestFailure::Status {
                    status,
                    text: e.to_string(),
                });
            }
            Err(e) => {
                return Err(RequestFailure::Other(FetchError::Transient(e.to_string())));
            }
        };
        let encoded = frames
            .pop()
            .ok_or(RequestFailure::Other(FetchError::Transient(
                "réponse WADO-RS vide".into(),
            )))?;
        received();
        Ok(encoded)
    };
    let decode = async |transfer_syntax: String, stored_syntax: Option<String>, bytes: Vec<u8>| {
        decode_worker::decode(DecodeJob {
            transfer_syntax,
            stored_syntax,
            bytes,
            pixel: pixel.clone(),
            lut: meta.modality_lut,
            palette: palette.clone(),
        })
        .await
    };
    transcoding::fetch_frame(
        syntax,
        pixel,
        meta_syntax.as_deref(),
        series_uid,
        request,
        decode,
    )
    .await
}

/// How far from the displayed frame to prefetch so that the neighbourhood
/// fits in the frame cache (otherwise prefetching evicts the frames it
/// just loaded and starts over forever).
fn prefetch_distance(stack: &ImageStack) -> Option<usize> {
    let frame_bytes = decoded_frame_bytes(stack)?;
    let resident = cache_budget_bytes() / frame_bytes.max(1);
    (resident < stack.len()).then(|| (resident / 2).saturating_sub(1).max(1))
}

/// Whether the decoded frames of `stack` do not all fit in the frame cache.
pub fn larger_than_cache(stack: &ImageStack) -> bool {
    prefetch_distance(stack).is_some()
}

/// Cache bytes of a decoded frame of `stack` (`DecodedFrame::bytes`):
/// 4 per sample, f32 grey values or RGBA.
fn decoded_frame_bytes(stack: &ImageStack) -> Option<usize> {
    let p = stack.instances.first()?.pixel.as_ref()?;
    Some(usize::from(p.rows) * usize::from(p.columns) * 4)
}

fn notify_evicted(evicted: impl IntoIterator<Item = FrameKey>) {
    for (series_uid, index) in evicted {
        let store = CACHE.with_borrow(|c| c.stores.get(&series_uid).and_then(Weak::upgrade));
        if let Some(inner) = store
            && let Some(queue) = inner.queue.borrow_mut().as_mut()
        {
            queue.mark_evicted(index);
        }
    }
}

#[cfg(test)]
/// An axial CT of `slices` images of `n × n` 1 mm pixels, 2 mm apart from z = 0.
pub(crate) fn test_axial_stack(n: u16, slices: usize) -> ImageStack {
    test_axial_stack_of("1", "2", "3", "", n, slices)
}

#[cfg(test)]
/// [`test_axial_stack`] in study `study`, series `series` of patient
/// `patient`, its instances `{sop}.{k}`.
pub(crate) fn test_axial_stack_of(
    study: &str,
    series: &str,
    sop: &str,
    patient: &str,
    n: u16,
    slices: usize,
) -> ImageStack {
    let instances = (0..slices)
        .map(|k| {
            InstanceMeta::from_json(
                &oxideviewer_core::json::DicomJson::from_value(serde_json::json!({
                    "0020000D": {"vr": "UI", "Value": [study]},
                    "0020000E": {"vr": "UI", "Value": [series]},
                    "00080018": {"vr": "UI", "Value": [format!("{sop}.{k}")]},
                    "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
                    "00080060": {"vr": "CS", "Value": ["CT"]},
                    "00100020": {"vr": "LO", "Value": [patient]},
                    "00200052": {"vr": "UI", "Value": ["9"]},
                    "00280010": {"vr": "US", "Value": [n]},
                    "00280011": {"vr": "US", "Value": [n]},
                    "00280100": {"vr": "US", "Value": [16]},
                    "00200032": {"vr": "DS", "Value": [-(f64::from(n) / 2.0), -(f64::from(n) / 2.0), 2.0 * k as f64]},
                    "00200037": {"vr": "DS", "Value": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]},
                    "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
                }))
                .unwrap(),
            )
            .unwrap()
        })
        .collect();
    ImageStack::from_series(instances)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::PlaneKey;
    use oxideviewer_core::volume::reslice_stack;

    /// An endoscopy instance: a video (`.102` Video Endoscopic, as Orthanc
    /// lists it: no syntax) or a still.
    fn endoscopy(sop: &str, number: i32, video: bool) -> InstanceMeta {
        let (class, photometric) = if video {
            ("1.2.840.10008.5.1.4.1.1.77.1.1.1", "YBR_PARTIAL_420")
        } else {
            ("1.2.840.10008.5.1.4.1.1.77.1.1", "RGB")
        };
        InstanceMeta::from_json(
            &oxideviewer_core::json::DicomJson::from_value(serde_json::json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": [sop]},
                "00080016": {"vr": "UI", "Value": [class]},
                "00080060": {"vr": "CS", "Value": ["ES"]},
                "00200013": {"vr": "IS", "Value": [number]},
                "00280002": {"vr": "US", "Value": [3]},
                "00280004": {"vr": "CS", "Value": [photometric]},
                "00280010": {"vr": "US", "Value": [144]},
                "00280011": {"vr": "US", "Value": [192]},
                "00280100": {"vr": "US", "Value": [8]},
                "00280008": {"vr": "IS", "Value": [if video { 48 } else { 1 }]}
            }))
            .unwrap(),
        )
        .unwrap()
    }

    /// A store of `stack` whose metadata have not been published yet.
    fn pending(stack: ImageStack) -> (SeriesStore, Arc<ImageStack>) {
        let stack = Arc::new(stack);
        let store = SeriesStore::loaded_for_test((*stack).clone());
        store.0.stack.set(None);
        store.0.is_slide.set(None);
        store.0.is_video.set(None);
        *store.0.loaded_stack.borrow_mut() = None;
        (store, stack)
    }

    #[test]
    fn store_publishes_is_video_before_the_stack() {
        let (store, stack) = pending(ImageStack::from_series(vec![
            endoscopy("v1", 1, true),
            endoscopy("v2", 2, true),
        ]));
        assert!(is_video_stack(&stack));
        assert_eq!(store.is_video(), None);
        // What the series is comes first: no cell mounts a stack viewport.
        store.publish_kind(&Ok(stack.clone()), None);
        assert_eq!(store.is_video(), Some(true));
        assert_eq!(store.is_slide(), Some(false));
        assert!(store.stack_untracked().is_none());
        assert_eq!(store.videos().len(), 2);
        store.publish(Ok(stack), None);
        assert!(store.stack_untracked().is_some_and(|s| s.is_ok()));
        assert_eq!(store.is_video(), Some(true));
        // A mixed series is not a video series: its stills make the stack.
        let (mixed, stack) = pending(ImageStack::from_series(vec![
            endoscopy("s1", 1, false),
            endoscopy("s2", 2, false),
            endoscopy("v", 3, true),
        ]));
        mixed.publish(Ok(stack), None);
        assert_eq!(mixed.is_video(), Some(false));
        assert_eq!(mixed.videos().len(), 1);
        assert_eq!(mixed.stack_untracked().unwrap().unwrap().len(), 2);
    }

    #[test]
    fn no_frame_is_requested_for_a_video() {
        let (store, stack) = pending(ImageStack::from_series(vec![endoscopy("v", 1, true)]));
        store.publish(Ok(stack), None);
        // No download queue: `schedule_downloads` never takes the store, and
        // no segmentation is made on it.
        assert!(store.0.queue.borrow().is_none());
        assert!(store.segmentations_untracked().is_empty());
        // The stills of a mixed series are downloaded as any stack.
        let (mixed, stack) = pending(ImageStack::from_series(vec![
            endoscopy("s", 1, false),
            endoscopy("v", 2, true),
        ]));
        mixed.publish(Ok(stack), None);
        let batch = mixed
            .0
            .queue
            .borrow_mut()
            .as_mut()
            .map(|q| q.next_batch(0, 8));
        assert_eq!(batch, Some(vec![0]));
    }

    /// A base store of a 32² × 16 axial CT, its volume (value = column + 100 × slice) and
    /// its coronal plane at the identity.
    fn coronal_of_a_base() -> (SeriesStore, Arc<Volume>, SeriesStore) {
        let (n, slices) = (32usize, 16usize);
        let stack = test_axial_stack(n as u16, slices);
        let frames: Vec<Vec<f32>> = (0..slices)
            .map(|k| {
                (0..n * n)
                    .map(|i| (i % n) as f32 + 100.0 * k as f32)
                    .collect()
            })
            .collect();
        let views: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        let volume = Arc::new(Volume::from_stack(&stack, &views, usize::MAX).unwrap());
        let base = SeriesStore::loaded_for_test(stack);
        let coronal = SeriesStore::reslice(
            &base,
            volume.clone(),
            MprPlane::Coronal,
            MprOrientation::IDENTITY,
        )
        .unwrap();
        (base, volume, coronal)
    }

    fn stack_of(store: &SeriesStore) -> Arc<ImageStack> {
        store.stack_untracked().unwrap().unwrap()
    }

    #[test]
    fn a_preview_shows_a_reduced_turned_image_and_keeps_the_stack() {
        let (_base, volume, coronal) = coronal_of_a_base();
        let before = stack_of(&coronal);
        let point = Vec3::new(0.0, 0.0, 16.0);
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.5);
        coronal.set_preview(Some((turned, point)));
        assert!(coronal.mpr_previewing());
        let preview = coronal.mpr_preview().unwrap();
        // The stack, its generation and its images as they were.
        assert!(Arc::ptr_eq(&stack_of(&coronal), &before));
        assert_eq!(coronal.mpr_generation_untracked(), 0);
        assert!(coronal.mpr().unwrap().2.is_lattice());
        // The turned plane through the point, at half the resolution (1 mm pixels in full).
        let full = plane_grid(&volume, &turned, MprPlane::Coronal, GridScale::Full);
        let normal = preview.plane.normal();
        assert!(
            (normal
                .dot(turned.directions(&volume, MprPlane::Coronal).0)
                .abs()
                - 1.0)
                .abs()
                < 1e-9
        );
        assert!(
            (point - preview.plane.position).dot(normal).abs() <= full.step(&volume) / 2.0 + 1e-9
        );
        assert_eq!(preview.plane.col_spacing, 2.0);
        assert_eq!(preview.index, index_of(&volume, &full, point).unwrap());
        let (w, h) = full.size(&volume);
        assert!(preview.frame.width * 2 <= w + 1 && preview.frame.height * 2 <= h + 1);
        // The corner tells the previewed angle; the image is made once.
        assert!((coronal.oblique_deg().unwrap() - 0.5f64.to_degrees()).abs() < 1e-9);
        assert_eq!(
            coronal.mpr_preview().unwrap().generation,
            preview.generation
        );
        // An orientation keeping the plane (turned in its own view) previews nothing.
        let own = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Coronal, 0.5);
        coronal.set_preview(Some((own, point)));
        assert!(!coronal.mpr_previewing());
        assert!(coronal.mpr_preview().is_none());
        // Released: the orientation kept, then the preview stopped.
        coronal.set_preview(Some((turned, point)));
        assert!(coronal.set_orientation(turned));
        coronal.set_preview(Some((turned, point)));
        assert!(!coronal.mpr_previewing());
        assert!(!coronal.mpr_at_identity());
        assert!(coronal.set_orientation(MprOrientation::IDENTITY));
        assert!(coronal.mpr_at_identity());
    }

    #[test]
    fn a_lattice_plane_lists_the_images_its_slab_combines() {
        let (_base, volume, coronal) = coronal_of_a_base();
        let grid = coronal.mpr().unwrap().2;
        assert!(grid.is_lattice());
        let mip = Slab::new(SlabMode::Mip, 6.5).unwrap();
        let mut combined = lattice_slab_images(
            10,
            grid.count(&volume),
            grid.step(&volume),
            mip.thickness_mm,
        );
        let mut listed = coronal.slab_frames(10, mip);
        assert_eq!(listed[0], 10);
        listed.sort_unstable();
        combined.sort_unstable();
        assert_eq!(listed, combined);
        assert_eq!(listed, (7..=13).collect::<Vec<_>>());
    }

    #[test]
    fn set_orientation_bumps_generation_and_keeps_identity_stack_equal() {
        let (base, volume, coronal) = coronal_of_a_base();
        let identity = reslice_stack(&volume, MprPlane::Coronal, stack_of(&base).meta(0));
        // At the identity: today's stack, generation 0, the voxels as they are.
        assert_eq!(*stack_of(&coronal), identity);
        assert_eq!(coronal.mpr_generation_untracked(), 0);
        assert!(coronal.mpr().unwrap().2.is_lattice());
        let before = coronal.frame(10).unwrap();
        assert_eq!(before.values, volume.reslice(MprPlane::Coronal, 10).0);
        // Turned by 30° in the axial view: another grid, a new generation, new SOPs.
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.5);
        assert!(coronal.set_orientation(turned));
        let generation = coronal.mpr_generation_untracked();
        assert!(generation > 0);
        let oblique = stack_of(&coronal);
        assert_ne!(*oblique, identity);
        assert!(
            oblique
                .meta(0)
                .sop_instance_uid
                .contains(&format!(".g{generation}."))
        );
        assert!(!coronal.mpr().unwrap().2.is_lattice());
        assert!((coronal.oblique_deg().unwrap() - 0.5f64.to_degrees()).abs() < 1e-9);
        // A small oblique image is resliced at once.
        let grid = coronal.mpr().unwrap().2;
        let frame = coronal.frame(10).unwrap();
        assert_eq!(frame.values, volume.reslice_grid(&grid, 10).0);
        assert!(!coronal.frame_pending(10));
        // Same index, another orientation: another geometry key.
        let size = |s: &ImageStack| {
            let p = s.meta(0).pixel.as_ref().unwrap();
            (u32::from(p.columns), u32::from(p.rows))
        };
        assert_ne!(
            PlaneKey::new(&identity.plane(10).unwrap(), size(&identity)),
            PlaneKey::new(&oblique.plane(10).unwrap(), size(&oblique)),
        );
        assert_eq!(
            PlaneKey::new(&oblique.plane(10).unwrap(), size(&oblique)),
            PlaneKey::new(&stack_of(&coronal).plane(10).unwrap(), size(&oblique)),
        );
        // The same orientation, or one turned by a hair in the coronal view: nothing changes.
        assert!(!coronal.set_orientation(turned));
        assert!(!coronal.set_orientation(turned.rotated(&volume, MprPlane::Coronal, 1e-15)));
        assert_eq!(coronal.mpr_generation_untracked(), generation);
        // Back at the identity: today's stack and voxels again, under a new generation.
        assert!(coronal.set_orientation(MprOrientation::IDENTITY));
        assert!(coronal.mpr_generation_untracked() > generation);
        assert_eq!(*stack_of(&coronal), identity);
        assert_eq!(coronal.frame(10).unwrap().values, before.values);
        // An acquired series has no orientation.
        assert!(!base.set_orientation(turned));
        assert_eq!(base.mpr_generation_untracked(), 0);
    }

    #[test]
    fn painting_an_oblique_plane_edits_the_source_and_undoes() {
        let (base, volume, coronal) = coronal_of_a_base();
        let seg = base.add_segmentation("S").unwrap();
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.5);
        assert!(coronal.set_orientation(turned));
        let index = stack_of(&coronal).len() / 2;
        let mut plane = coronal.plane_labelmap(&seg, index).unwrap();
        let (w, h) = (plane.cols, plane.rows);
        assert_eq!((w, h), {
            let (w, h) = coronal.mpr().unwrap().2.size(&volume);
            (w as usize, h as usize)
        });
        // A disc of label 1 at the image's centre.
        let painted: Vec<(usize, usize)> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let (dx, dy) = (x as f64 - w as f64 / 2.0, y as f64 - h as f64 / 2.0);
                dx * dx + dy * dy <= 16.0
            })
            .collect();
        for &(x, y) in &painted {
            plane.set(x, y, 0, 1);
        }
        seg.begin_voxel_stroke();
        seg.edit_voxels(|map| coronal.write_plane(map, index, plane.slice(0)));
        seg.end_voxel_stroke();
        let voxels = seg.with_labelmap(|m| {
            (0..m.slices)
                .map(|k| m.slice(k).iter().filter(|&&v| v != 0).count())
                .sum::<usize>()
        });
        assert!(voxels > 0);
        // Read back in the same plane: every painted pixel shows, nothing else.
        let labels = coronal.labels(&seg, index).unwrap();
        for &(x, y) in &painted {
            assert_eq!(labels[y * w + x], 1, "({x}, {y})");
        }
        // The acquired series' slices hold the stroke too (where the plane crosses them).
        assert!(base.labels(&seg, 8).unwrap().contains(&1));
        // Ctrl+Z gives back the labelmap of before, exactly.
        seg.undo();
        assert!(seg.with_labelmap(|m| (0..m.slices).all(|k| m.slice(k).iter().all(|&v| v == 0))));
        assert!(coronal.labels(&seg, index).unwrap().iter().all(|&v| v == 0));
    }

    #[test]
    fn slab_frames_are_requested_first() {
        // A 20 mm slab about frame 40 of a 2 mm stack (frames 35 to 45, nearest first)
        // while the store's current frame is 10.
        let slab: Vec<usize> = [40, 39, 41, 38, 42, 37, 43, 36, 44, 35, 45].to_vec();
        let mut queue = FetchQueue::new(64);
        // Near pass: the slab's frames before the frames near the current one.
        assert_eq!(
            take_frames(&mut queue, &[], &slab, 10, 4, Some(NEAR_FRAMES)),
            [40, 39, 41, 38]
        );
        let rest = take_frames(&mut queue, &[], &slab, 10, 20, Some(NEAR_FRAMES));
        assert_eq!(&rest[..7], &[42, 37, 43, 36, 44, 35, 45]);
        assert_eq!(&rest[7..], &[10, 11, 9, 12, 8]);
        // A report's frames come first still.
        let mut queue = FetchQueue::new(64);
        assert_eq!(
            take_frames(&mut queue, &[3], &slab, 10, 3, Some(NEAR_FRAMES)),
            [3, 40, 39]
        );
        // The pass beyond the near frames goes by distance only.
        let mut queue = FetchQueue::new(64);
        assert_eq!(
            take_frames(&mut queue, &[], &slab, 10, 3, None),
            [10, 11, 9]
        );
    }

    #[test]
    fn an_mpr_slab_is_the_projection_of_the_volume() {
        let (base, volume, coronal) = coronal_of_a_base();
        let axial = SeriesStore::reslice(
            &base,
            volume.clone(),
            MprPlane::Axial,
            MprOrientation::IDENTITY,
        )
        .unwrap();
        // Axial images 2 mm apart: a 10 mm MIP about image 8 holds images 6 … 10.
        let mip = Slab::new(SlabMode::Mip, 10.0).unwrap();
        assert_eq!(axial.slab_frames(8, mip).len(), 5);
        let SlabFrame::Ready(frame) = axial.slab_frame(8, mip) else {
            panic!("a small slab is projected at once");
        };
        let (_, _, grid) = axial.mpr().unwrap();
        assert_eq!(frame.values, volume.slab_plane(&grid, 8, mip));
        assert_eq!((frame.values[0], frame.values[31]), (1000.0, 1031.0));
        assert_eq!((frame.min, frame.max), (1000.0, 1031.0));
        // A slab thinner than two images is the image itself.
        let thin = Slab::new(SlabMode::Mip, 1.0).unwrap();
        assert_eq!(
            axial.slab_frame(8, thin),
            SlabFrame::Ready(axial.frame(8).unwrap())
        );
        // A turned plane: trilinear planes of the oblique grid, the same as the oracle's.
        let turned = MprOrientation::IDENTITY.rotated(&volume, MprPlane::Axial, 0.5);
        assert!(coronal.set_orientation(turned));
        let (_, _, grid) = coronal.mpr().unwrap();
        assert!(!grid.is_lattice());
        let mean = Slab::new(SlabMode::Mean, 4.0).unwrap();
        let index = grid.count(&volume) / 2;
        let SlabFrame::Ready(frame) = coronal.slab_frame(index, mean) else {
            panic!("a small slab is projected at once");
        };
        assert_eq!(frame.values, volume.slab_plane(&grid, index, mean));
        assert_ne!(frame.values, coronal.frame(index).unwrap().values);
    }

    #[test]
    fn slab_steps_and_combined_range() {
        // 11 frames of 512²: one block (2.9 M samples ≤ 2²²); 41 frames: by rows.
        const { assert!(11 * 512 * 512 <= SLAB_BLOCK_SAMPLES) };
        assert_eq!(slab_rows_per_step(41, 512), 199);
        assert_eq!(slab_rows_per_step(0, 0), SLAB_BLOCK_SAMPLES);
        assert_eq!(slab_rows_per_step(10_000, 1024), 1);
        let a = [0.0, f32::NAN, -500.0];
        let b = [300.0, f32::NAN, 0.0];
        let mip = combined_frame(&[&a, &b], SlabMode::Mip, 3, 1);
        assert_eq!(mip.values[0], 300.0);
        assert!(mip.values[1].is_nan());
        assert_eq!((mip.min, mip.max), (0.0, 300.0));
        let mean = combined_frame(&[&a, &b], SlabMode::Mean, 3, 1);
        assert_eq!((mean.values[0], mean.values[2]), (150.0, -250.0));
        assert_eq!(
            slab_key(Slab::new(SlabMode::Mip, 20.0).unwrap()),
            (SlabMode::Mip, 20f64.to_bits())
        );
    }

    #[test]
    fn cropped_keeps_the_top_left_part() {
        let colour = DecodedFrame {
            width: 3,
            height: 2,
            values: Vec::new(),
            rgba: Some((0..24).collect()),
            indices: None,
            min: 0.0,
            max: 255.0,
        };
        let c = colour.clone().cropped(2, 1);
        assert_eq!((c.width, c.height), (2, 1));
        assert_eq!(c.rgba, Some((0..8).collect()));
        assert_eq!(colour.clone().cropped(5, 5), colour);
        let grey = DecodedFrame {
            width: 3,
            height: 2,
            values: vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
            rgba: None,
            indices: None,
            min: 0.0,
            max: 5.0,
        };
        assert_eq!(grey.cropped(2, 2).values, vec![0.0, 1.0, 3.0, 4.0]);
    }

    #[test]
    fn colour_thumbnails_show_what_the_viewport_shows() {
        // A YBR_FULL frame: decoded to RGB once, the thumbnail's bytes are
        // the texture the viewport draws (neutral brightness and contrast).
        use oxideviewer_core::image::{ColorAdjust, decode_frame};
        use oxideviewer_core::study::PixelModule;
        let pm = PixelModule {
            rows: 1,
            columns: 2,
            samples_per_pixel: 3,
            photometric: Photometric::YbrFull,
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            signed: false,
            planar_configuration: 0,
            number_of_frames: 1,
        };
        let image = decode_frame(
            &[76, 85, 255, 255, 128, 128],
            "1.2.840.10008.1.2.1",
            &pm,
            None,
        )
        .unwrap();
        let frame =
            DecodedFrame::from_decoded(&image.frame, &image.photometric, &ModalityLut::default());
        let voi = VoiWindow::from_min_max(0.0, 255.0);
        let thumbnail = frame.to_rgba(&voi, &Photometric::YbrFull);
        assert_eq!(thumbnail, vec![254, 0, 0, 255, 255, 255, 255, 255]);
        let viewport = render_rgba(
            &image.frame,
            &ModalityLut::default(),
            &voi,
            &image.photometric,
            false,
            None,
            &ColorAdjust::IDENTITY,
        );
        assert_eq!(thumbnail, viewport);
    }

    #[test]
    fn to_rgba_applies_the_window_and_monochrome1() {
        let frame = DecodedFrame {
            width: 2,
            height: 1,
            values: vec![-1000.0, 1000.0],
            rgba: None,
            indices: None,
            min: -1000.0,
            max: 1000.0,
        };
        let voi = VoiWindow::from_min_max(-1000.0, 1000.0);
        assert_eq!(
            frame.to_rgba(&voi, &Photometric::Monochrome2),
            vec![0, 0, 0, 255, 255, 255, 255, 255]
        );
        assert_eq!(
            frame.to_rgba(&voi, &Photometric::Monochrome1),
            vec![255, 255, 255, 255, 0, 0, 0, 255]
        );
    }
}
