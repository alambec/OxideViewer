//! Key images of the open study (BF-26): the images the reader marks with `K`
//! (or the toolbar's star) under a Key Object Selection title, kept by the
//! workspace's [`KeyImageStore`] until they are stored as KOS documents.
//!
//! An image is a DICOM instance and its frame, never a slice number: the
//! badge of a cell looks the shown instance up ([`image_key`]), so it stays
//! right whatever the order of the stack (localizers set apart, another
//! sort). What may be marked is decided by [`markable`] (pure): a native
//! image; an MPR plane (straight, oblique or a slab), a 3D view or a slide
//! too, as an image made of what the cell shows ([`DerivedImage`], written
//! by `core::capture` with the KOS); never a document or a video.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use dicom_dictionary_std::tags;
use leptos::prelude::*;
use oxideviewer_core::geometry::{ImagePlane, Vec3};
use oxideviewer_core::kos::{KeyImageRef, KeyObjectTitle, KosDocument, KosOptions, encode_kos};
use oxideviewer_core::mpr::{Slab, SlabMode};
use oxideviewer_core::pr::PresentationSummary;
use oxideviewer_core::sr::Evidence;
use oxideviewer_core::stack::ImageStack;
use oxideviewer_core::study::{InstanceMeta, SeriesSummary};
use serde::{Deserialize, Serialize};

use crate::i18n::{tr, trf};

/// `localStorage` key of the current title (its CID 7010 code value).
pub const TITLE_STORAGE_KEY: &str = "oxideviewer.keyTitle";

/// The presentation state a key image is shown with (decision 5): the PR the
/// cell applied to that image when it was marked, or the one a KOS read back
/// associates with it. Always of the image's study.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PresentationRef {
    pub series_uid: String,
    pub sop_class_uid: String,
    pub sop_uid: String,
}

/// The KOS document a key image was read from.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KoSource {
    pub series_uid: String,
    pub sop_uid: String,
}

/// A key image: an instance (and its frame) under a title. Its identity is
/// (`sop_uid`, `frame`, `title`) ([`KeyImage::same_mark`]); the rest says
/// what the list shows of it. Serialisable for the reading draft.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyImage {
    /// Session id given by the store (0 until added).
    pub id: u32,
    pub title: KeyObjectTitle,
    pub study_uid: String,
    pub series_uid: String,
    pub sop_class_uid: String,
    pub sop_uid: String,
    /// 1-based frame of a multi-frame instance; `None` for the whole
    /// instance: a single-frame one, or a multi-frame one a KOS read back
    /// references without frames (its badge on every frame).
    pub frame: Option<u32>,
    pub series_number: Option<i32>,
    pub series_description: String,
    /// Its index (0-based) in the stack of its series and that stack's
    /// length when it was marked or placed: what the row says (« coupe
    /// i/n »), never its identity.
    pub slice: Option<usize>,
    pub slices: Option<usize>,
    /// The slab shown when it was marked: the image is the central one of
    /// that slab, which a KOS cannot say ([`KeyImage::slab_note`]).
    pub slab: Option<Slab>,
    pub presentation: Option<PresentationRef>,
    /// The KOS it was read from; `None` for an image marked here.
    pub source: Option<KoSource>,
    /// Read back from a KOS without a place in the study: listed, no jump.
    pub unplaced: Option<Unplaced>,
    /// An image made of what the cell showed (an MPR plane, a 3D view, a slide), stored
    /// with the KOS; its instance (`sop_uid`…) is that image's.
    pub derived: Option<DerivedImage>,
}

/// An image made for a key image of a view no stored instance holds (`core::capture`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DerivedImage {
    /// The series it was made of (the base of an MPR, the series of a 3D view or a slide):
    /// its patient and study are the image's.
    pub source_series: String,
    pub view: DerivedView,
    /// The Part 10 file, until stored; the draft keeps it apart from its record.
    #[serde(skip)]
    pub part10: Option<Arc<Vec<u8>>>,
    /// Where the draft keeps `part10` (index of its blobs), when the record is written.
    pub blob: Option<usize>,
}

impl PartialEq for DerivedImage {
    /// The same image made of the same view (the bytes are not compared).
    fn eq(&self, other: &Self) -> bool {
        self.source_series == other.source_series && self.view == other.view
    }
}

/// What a derived image shows.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum DerivedView {
    /// An MPR plane of `source_series`: its image plane and slab, and the name of its
    /// orientation (`Axial`…): what the badge and the jump find it by.
    Plane {
        plane: ImagePlane,
        plane_name: String,
        slab: Option<Slab>,
        /// Centre of the image (patient space): where the jump puts the crosshair.
        centre: Vec3,
    },
    /// The pixels of a 3D view or of a slide.
    #[default]
    Capture,
}

impl DerivedView {
    /// Whether `self` and `other` are the same MPR plane (within a hundredth of a mm and of
    /// a degree's sine) with the same slab: marking it again unmarks it.
    pub fn same_plane(&self, other: &DerivedView) -> bool {
        match (self, other) {
            (
                DerivedView::Plane {
                    plane: a, slab: sa, ..
                },
                DerivedView::Plane {
                    plane: b, slab: sb, ..
                },
            ) => {
                let close = |u: Vec3, v: Vec3, eps: f64| (u - v).norm() < eps;
                close(a.position, b.position, 0.01)
                    && close(a.row_cosines, b.row_cosines, 1e-4)
                    && close(a.col_cosines, b.col_cosines, 1e-4)
                    && sa == sb
            }
            _ => false,
        }
    }
}

/// Why a key image read back from a KOS is on no image of the study
/// (decision 6): it is listed, without a jump.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unplaced {
    /// It belongs to another study (opening it is BF-06).
    OutsideStudy,
    /// No series of the study holds it.
    NotFound,
}

impl Unplaced {
    /// What its row says.
    pub fn message(self) -> &'static str {
        match self {
            Unplaced::OutsideStudy => tr("hors de l'étude"),
            Unplaced::NotFound => tr("introuvable"),
        }
    }
}

impl KeyImage {
    /// Whether `other` is the same mark: same instance, frame and title; for two images made
    /// of MPR planes, the same plane of the same series ([`DerivedView::same_plane`]) and title.
    pub fn same_mark(&self, other: &KeyImage) -> bool {
        if let (Some(a), Some(b)) = (&self.derived, &other.derived)
            && a.source_series == b.source_series
            && a.view.same_plane(&b.view)
        {
            return self.title == other.title;
        }
        !self.sop_uid.is_empty()
            && self.sop_uid == other.sop_uid
            && self.frame == other.frame
            && self.title == other.title
    }

    /// Its identity as a key: (`sop_uid`, `frame`, `title`).
    fn mark_key(&self) -> MarkKey {
        (self.sop_uid.clone(), self.frame, self.title.clone())
    }

    /// What a KOS writes of it (the PR in the image's study; a PR whose
    /// series is unknown, read from a KOS whose evidence does not list it,
    /// is left out: the evidence could not name it).
    pub fn to_ref(&self) -> KeyImageRef {
        KeyImageRef {
            image: Evidence {
                study_uid: self.study_uid.clone(),
                series_uid: self.series_uid.clone(),
                sop_class_uid: self.sop_class_uid.clone(),
                sop_instance_uid: self.sop_uid.clone(),
            },
            frames: self.frame.into_iter().collect(),
            presentation: self
                .presentation
                .as_ref()
                .filter(|p| !p.series_uid.is_empty())
                .map(|p| Evidence {
                    study_uid: self.study_uid.clone(),
                    series_uid: p.series_uid.clone(),
                    sop_class_uid: p.sop_class_uid.clone(),
                    sop_instance_uid: p.sop_uid.clone(),
                }),
        }
    }

    /// « image centrale d'une épaisseur MIP de 10 mm » for an image marked
    /// on a slab.
    pub fn slab_note(&self) -> Option<String> {
        self.slab.as_ref().map(slab_note)
    }
}

/// The note of an image marked on `slab`.
pub fn slab_note(slab: &Slab) -> String {
    trf(
        "image centrale d'une épaisseur {mode} de {mm} mm",
        &[
            ("mode", slab_mode_label(slab).to_owned()),
            ("mm", thickness_label(slab)),
        ],
    )
}

/// « MIP », « MinIP » or « moyenne ».
pub fn slab_mode_label(slab: &Slab) -> &'static str {
    match slab.mode {
        SlabMode::Mip => "MIP",
        SlabMode::MinIp => "MinIP",
        SlabMode::Mean => tr("moyenne"),
    }
}

/// The thickness of `slab` in mm, one decimal unless whole (« 10 », « 2.5 »).
pub fn thickness_label(slab: &Slab) -> String {
    let mm = format!("{:.1}", slab.thickness_mm);
    mm.strip_suffix(".0").unwrap_or(&mm).to_owned()
}

/// The label of a title: the offered ones in the interface language, the
/// others by their DICOM meaning (English) or, outside CID 7010, their Code
/// Meaning.
pub fn title_label(title: &KeyObjectTitle) -> String {
    let text = match title {
        KeyObjectTitle::OfInterest => tr("Image d'intérêt"),
        KeyObjectTitle::ForReportAttachment => tr("Pour le compte rendu"),
        KeyObjectTitle::ForTeaching => tr("Pour l'enseignement"),
        KeyObjectTitle::ForConference => tr("Pour la RCP"),
        KeyObjectTitle::ForSurgery => tr("Pour la chirurgie"),
        KeyObjectTitle::ForTherapy => tr("Pour le traitement"),
        KeyObjectTitle::ForResearch => tr("Pour la recherche"),
        KeyObjectTitle::ForReferringProvider => tr("Pour le correspondant"),
        KeyObjectTitle::BestInSet => tr("Meilleure de la série"),
        other => return other.meaning().to_owned(),
    };
    text.to_owned()
}

/// The current title kept in this browser (`stored`: the value under
/// [`TITLE_STORAGE_KEY`]): an offered title's code value, else « Of
/// Interest ».
pub fn title_from_stored(stored: Option<&str>) -> KeyObjectTitle {
    stored
        .and_then(KeyObjectTitle::from_code_value)
        .filter(KeyObjectTitle::is_offered)
        .unwrap_or_default()
}

/// The current title kept in this browser.
fn load_title() -> KeyObjectTitle {
    #[cfg(target_arch = "wasm32")]
    {
        let stored = leptos::prelude::window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(TITLE_STORAGE_KEY).ok().flatten());
        title_from_stored(stored.as_deref())
    }
    #[cfg(not(target_arch = "wasm32"))]
    title_from_stored(None)
}

/// Keeps the current title in this browser (nothing when storage is off).
fn save_title(title: &KeyObjectTitle) {
    #[cfg(target_arch = "wasm32")]
    if let Some(storage) = leptos::prelude::window().local_storage().ok().flatten() {
        let _ = storage.set_item(TITLE_STORAGE_KEY, &title.code().value);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = title;
}

/// The instance shown at `slice` of `stack` and its frame (`None` for a
/// single-frame instance): what a mark and the badge are keyed by.
pub fn image_key(stack: &ImageStack, slice: usize) -> Option<(String, Option<u32>)> {
    let f = stack.frames.get(slice)?;
    let meta = stack.instances.get(f.instance)?;
    let multiframe = meta.pixel.as_ref().is_some_and(|p| p.number_of_frames > 1);
    Some((meta.sop_instance_uid.clone(), multiframe.then_some(f.frame)))
}

/// Why the active cell's image cannot be marked (decision 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No image shown (empty cell, stack not loaded yet).
    NoImage,
    /// A report or a document.
    Document,
    /// A video (BF-13): a KOS references images.
    Video,
}

impl Refusal {
    /// What `key-image-status` and the star's tooltip say.
    pub fn message(self) -> &'static str {
        match self {
            Refusal::NoImage => tr("Image clé : aucune image affichée."),
            Refusal::Document => tr("Image clé : aucune image dans un rapport ou un document."),
            Refusal::Video => tr("Image clé indisponible sur une vidéo."),
        }
    }
}

/// What a cell of images shows, for [`markable`].
#[derive(Debug, Clone, Copy)]
pub struct Shown<'a> {
    pub stack: &'a ImageStack,
    pub slice: Option<usize>,
    pub view: ShownView<'a>,
    /// The slab the cell shows (only one of at least two images).
    pub slab: Option<Slab>,
    /// The presentation state the cell applies, if any.
    pub presentation: Option<&'a PresentationSummary>,
}

/// What kind of view a cell of images shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShownView<'a> {
    /// The images of a series: its instances are marked.
    Native,
    /// An MPR plane (straight, oblique, or a slab) of `base_series`, oriented as
    /// `plane_name`: an image is made of it.
    Mpr {
        base_series: &'a str,
        plane_name: &'a str,
    },
    /// A 3D view or a whole slide of `source_series`: its pixels are captured.
    Capture { source_series: &'a str },
}

/// The key image the cell would mark (decision 3), id 0 and title « Of
/// Interest » ([`KeyImageStore::toggle`] gives both), or why not. On a slab
/// the central image is marked, with its note; the cell's PR goes with the
/// image when it references it (decision 5).
pub fn markable(shown: &Shown) -> Result<KeyImage, Refusal> {
    match shown.view {
        ShownView::Native => {}
        ShownView::Capture { source_series } => {
            let meta = shown
                .slice
                .and_then(|s| shown.stack.frames.get(s).map(|f| f.instance))
                .and_then(|i| shown.stack.instances.get(i))
                .or_else(|| shown.stack.instances.first())
                .ok_or(Refusal::NoImage)?;
            return Ok(derived_candidate(
                meta,
                source_series,
                DerivedView::Capture,
                None,
            ));
        }
        ShownView::Mpr {
            base_series,
            plane_name,
        } => {
            let slice = shown.slice.ok_or(Refusal::NoImage)?;
            let plane = shown.stack.plane(slice).ok_or(Refusal::NoImage)?;
            let meta = shown.stack.instances.first().ok_or(Refusal::NoImage)?;
            let (cols, rows) = shown
                .stack
                .meta(slice)
                .pixel
                .as_ref()
                .map_or((1, 1), |p| (p.columns, p.rows));
            let centre =
                plane.pixel_to_world((f64::from(cols) - 1.0) / 2.0, (f64::from(rows) - 1.0) / 2.0);
            let view = DerivedView::Plane {
                plane,
                plane_name: plane_name.to_owned(),
                slab: shown.slab,
                centre,
            };
            return Ok(derived_candidate(
                meta,
                base_series,
                view,
                Some((slice, shown.stack.len())),
            ));
        }
    }
    let slice = shown.slice.ok_or(Refusal::NoImage)?;
    let (sop_uid, frame) = image_key(shown.stack, slice).ok_or(Refusal::NoImage)?;
    let meta = shown.stack.meta(slice);
    let frame_number = shown.stack.frames[slice].frame;
    let presentation = shown
        .presentation
        .filter(|pr| {
            pr.references
                .iter()
                .any(|r| r.matches(&sop_uid, frame_number))
        })
        .map(|pr| PresentationRef {
            series_uid: pr.series_uid.clone(),
            sop_class_uid: pr.sop_class_uid.clone(),
            sop_uid: pr.sop_instance_uid.clone(),
        });
    Ok(KeyImage {
        id: 0,
        title: KeyObjectTitle::default(),
        study_uid: meta.study_uid.clone(),
        series_uid: meta.series_uid.clone(),
        sop_class_uid: meta.sop_class_uid.clone(),
        sop_uid,
        frame,
        series_number: meta.raw.i32(tags::SERIES_NUMBER),
        series_description: meta
            .raw
            .str(tags::SERIES_DESCRIPTION)
            .unwrap_or_default()
            .trim()
            .to_owned(),
        slice: Some(slice),
        slices: Some(shown.stack.len()),
        slab: shown.slab,
        presentation,
        source: None,
        unplaced: None,
        derived: None,
    })
}

/// The series of the images made for key images, as the list names it.
pub const DERIVED_SERIES_DESCRIPTION: &str = "Images clés reconstruites";

/// A key image to make of a view of `source_series` (whose study and patient are those of
/// `meta`): no instance yet (`sop_uid` empty, [`DerivedImage::part10`] none) until
/// [`KeyImageStore::toggle`]'s caller encodes it.
fn derived_candidate(
    meta: &InstanceMeta,
    source_series: &str,
    view: DerivedView,
    slice: Option<(usize, usize)>,
) -> KeyImage {
    KeyImage {
        id: 0,
        title: KeyObjectTitle::default(),
        study_uid: meta.study_uid.clone(),
        series_number: Some(oxideviewer_core::capture::CAPTURE_SERIES_NUMBER),
        series_description: tr(DERIVED_SERIES_DESCRIPTION).to_owned(),
        slice: slice.map(|(s, _)| s),
        slices: slice.map(|(_, n)| n),
        derived: Some(DerivedImage {
            source_series: source_series.to_owned(),
            view,
            part10: None,
            blob: None,
        }),
        ..KeyImage::default()
    }
}

/// What a derived image says it shows (Derivation Description, in the file: French as the
/// other texts the viewer writes): « MPR coronal oblique de la série 1, MIP 10 mm ».
pub fn plane_derivation(
    plane_name: &str,
    oblique: bool,
    series_number: Option<i32>,
    slab: Option<&Slab>,
) -> String {
    let orientation = match plane_name {
        "Axial" => "axial",
        "Coronal" => "coronal",
        "Sagittal" => "sagittal",
        other => other,
    };
    let mut text = format!("MPR {orientation}");
    if oblique {
        text.push_str(" oblique");
    }
    if let Some(n) = series_number {
        text.push_str(&format!(" de la série {n}"));
    }
    if let Some(slab) = slab {
        let mode = match slab.mode {
            SlabMode::Mip => "MIP",
            SlabMode::MinIp => "MinIP",
            SlabMode::Mean => "moyenne",
        };
        let mm = format!("{:.1}", slab.thickness_mm);
        text.push_str(&format!(
            ", {mode} {} mm",
            mm.strip_suffix(".0").unwrap_or(&mm)
        ));
    }
    text
}

/// Makes the image of `candidate`, a key image of an MPR plane ([`markable`]), of `values`
/// (`cols × rows` modality values of the plane shown, `window` the window shown), in the study
/// of `source` (an instance of the plane's base series) and the series `slot` (UID, empty for
/// a new one, and instance number): the candidate with its instance and file.
pub fn make_plane_image(
    mut candidate: KeyImage,
    values: &[f32],
    (cols, rows): (u32, u32),
    window: Option<(f64, f64)>,
    source: &InstanceMeta,
    slot: (String, i32),
    oblique: bool,
) -> Result<KeyImage, String> {
    use oxideviewer_core::capture::{CaptureOptions, Projection, Reformatted, encode_reformatted};
    let Some(derived) = candidate.derived.as_mut() else {
        return Err("not a derived image".into());
    };
    let DerivedView::Plane {
        plane,
        plane_name,
        slab,
        ..
    } = &derived.view
    else {
        return Err("not a plane".into());
    };
    let projection = slab.map(|s| match s.mode {
        SlabMode::Mip => Projection::Maximum,
        SlabMode::MinIp => Projection::Minimum,
        SlabMode::Mean => Projection::Mean,
    });
    let thickness = slab.map(|s| s.thickness_mm).or(plane.slice_thickness);
    let image = Reformatted {
        cols,
        rows,
        values,
        plane: *plane,
        thickness,
        projection,
        window,
    };
    let options = CaptureOptions {
        series_uid: slot.0,
        instance_number: slot.1,
        derivation: plane_derivation(
            plane_name,
            oblique,
            source.raw.i32(tags::SERIES_NUMBER),
            slab.as_ref(),
        ),
        ..CaptureOptions::default()
    };
    let encoded = encode_reformatted(source, &image, &options).map_err(|e| e.to_string())?;
    derived.part10 = Some(Arc::new(encoded.part10));
    candidate.series_uid = encoded.series_uid;
    candidate.sop_uid = encoded.sop_uid;
    candidate.sop_class_uid = encoded.sop_class_uid;
    candidate.frame = None;
    Ok(candidate)
}

/// Makes the image of `candidate`, a key image of a 3D view or a slide ([`markable`]), of
/// the `cols × rows` RGB pixels shown, in the study of `source` and the series `slot`;
/// `derivation` says what it shows.
pub fn make_capture_image(
    mut candidate: KeyImage,
    rgb: &[u8],
    (cols, rows): (u32, u32),
    source: &InstanceMeta,
    slot: (String, i32),
    derivation: String,
) -> Result<KeyImage, String> {
    use oxideviewer_core::capture::{CaptureOptions, encode_screen};
    let Some(derived) = candidate.derived.as_mut() else {
        return Err("not a derived image".into());
    };
    let options = CaptureOptions {
        series_uid: slot.0,
        instance_number: slot.1,
        derivation,
        ..CaptureOptions::default()
    };
    let encoded = encode_screen(source, rgb, cols, rows, &options).map_err(|e| e.to_string())?;
    derived.part10 = Some(Arc::new(encoded.part10));
    candidate.series_uid = encoded.series_uid;
    candidate.sop_uid = encoded.sop_uid;
    candidate.sop_class_uid = encoded.sop_class_uid;
    candidate.frame = None;
    Ok(candidate)
}

/// The list's order (decision 8): series (number, then UID), then slice (a
/// frame for want of one), then title.
pub fn order_rows(list: &mut [KeyImage]) {
    list.sort_by(|a, b| {
        let key = |k: &KeyImage| {
            (
                k.series_number.is_none(),
                k.series_number,
                k.series_uid.clone(),
                k.slice.is_none(),
                k.slice,
                k.frame,
                k.title.rank(),
                k.id,
            )
        };
        key(a).cmp(&key(b))
    });
}

/// A mark's identity: instance, frame, title.
type MarkKey = (String, Option<u32>, KeyObjectTitle);

/// The titles of each instance's marks, by SOP Instance UID: (frame,
/// titles in [`KeyObjectTitle::rank`] order).
type KeyIndex = HashMap<String, Vec<(Option<u32>, Vec<KeyObjectTitle>)>>;

fn build_index(list: &[KeyImage]) -> KeyIndex {
    let mut index = KeyIndex::new();
    for k in list {
        let frames = index.entry(k.sop_uid.clone()).or_default();
        match frames.iter_mut().find(|(f, _)| *f == k.frame) {
            Some((_, titles)) => {
                if !titles.contains(&k.title) {
                    titles.push(k.title.clone());
                }
            }
            None => frames.push((k.frame, vec![k.title.clone()])),
        }
    }
    for frames in index.values_mut() {
        for (_, titles) in frames.iter_mut() {
            titles.sort_by_key(KeyObjectTitle::rank);
        }
    }
    index
}

/// What [`KeyImageStore::toggle`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggled {
    Marked(u32),
    Unmarked(u32),
}

/// The key images of the study, the current title and the description
/// written in each KOS. `Copy`: pass it around freely. Changes go through
/// its methods, which keep an index by instance up to date (the badge of
/// every cell asks it at each slice shown).
#[derive(Debug, Clone, Copy)]
pub struct KeyImageStore {
    list: RwSignal<Vec<KeyImage>>,
    index: StoredValue<KeyIndex>,
    title: RwSignal<KeyObjectTitle>,
    /// The description written in each KOS (optional).
    pub description: RwSignal<String>,
    next_id: StoredValue<u32>,
    /// The key images stored on the PACS (or read from it), by id, as they
    /// were then: one retitled since is unsaved again.
    saved: StoredValue<HashMap<u32, KeyImage>>,
    /// Bumped by every change, the list's and the saved copies'.
    version: RwSignal<u64>,
    /// The series of the images made for key images, by study: its UID and the next
    /// instance number.
    derived_series: StoredValue<HashMap<String, (String, i32)>>,
    /// The images made for key images that the PACS took (SOP Instance UIDs).
    files_stored: StoredValue<HashSet<String>>,
}

impl Default for KeyImageStore {
    fn default() -> Self {
        KeyImageStore::new()
    }
}

impl KeyImageStore {
    /// An empty store whose current title is the one kept by this browser.
    pub fn new() -> KeyImageStore {
        KeyImageStore {
            list: RwSignal::new(Vec::new()),
            index: StoredValue::new(KeyIndex::new()),
            title: RwSignal::new(load_title()),
            description: RwSignal::new(String::new()),
            next_id: StoredValue::new(1),
            saved: StoredValue::new(HashMap::new()),
            version: RwSignal::new(0),
            derived_series: StoredValue::new(HashMap::new()),
            files_stored: StoredValue::new(HashSet::new()),
        }
    }

    /// The series an image made for a key image of study `study` goes in (one per study,
    /// made on the first) and its instance number: (series UID, empty for a new one, number).
    pub fn derived_slot(&self, study: &str) -> (String, i32) {
        self.derived_series
            .with_value(|m| m.get(study).cloned().unwrap_or_else(|| (String::new(), 1)))
    }

    /// Image `next - 1` of study `study` was made in series `series_uid`.
    pub fn derived_made(&self, study: &str, series_uid: &str, next: i32) {
        self.derived_series.update_value(|m| {
            m.insert(study.to_owned(), (series_uid.to_owned(), next));
        });
    }

    /// The files of the images made for the key images of study `study` that the PACS has
    /// not taken yet: (SOP Instance UID, Part 10).
    pub fn pending_files(&self, study: &str) -> Vec<(String, Arc<Vec<u8>>)> {
        self.list.with_untracked(|l| {
            self.files_stored.with_value(|stored| {
                l.iter()
                    .filter(|k| k.study_uid == study && !stored.contains(&k.sop_uid))
                    .filter_map(|k| {
                        let file = k.derived.as_ref()?.part10.clone()?;
                        Some((k.sop_uid.clone(), file))
                    })
                    .collect()
            })
        })
    }

    /// Every file of the images made for the key images of study `study` (for a download).
    pub fn derived_files(&self, study: &str) -> Vec<(String, Arc<Vec<u8>>)> {
        self.list.with_untracked(|l| {
            l.iter()
                .filter(|k| k.study_uid == study)
                .filter_map(|k| {
                    let file = k.derived.as_ref()?.part10.clone()?;
                    Some((k.sop_uid.clone(), file))
                })
                .collect()
        })
    }

    /// The PACS took the images `sops` made for key images.
    pub fn files_were_stored(&self, sops: &[String]) {
        self.files_stored
            .update_value(|stored| stored.extend(sops.iter().cloned()));
    }

    /// Whether `candidate` (what `K` would mark) is marked with `title` (tracked): an
    /// instance by the index, an MPR plane by a scan of the list.
    pub fn has_mark(&self, candidate: &KeyImage, title: &KeyObjectTitle) -> bool {
        if candidate.derived.is_none() {
            return self.has(&candidate.sop_uid, candidate.frame, title);
        }
        let mut probe = candidate.clone();
        probe.title = title.clone();
        self.list.with(|l| l.iter().any(|k| k.same_mark(&probe)))
    }

    /// The titles an MPR plane `view` of series `source_series` is marked with, in
    /// [`KeyObjectTitle::rank`] order (tracked).
    pub fn on_plane(&self, source_series: &str, view: &DerivedView) -> Vec<KeyObjectTitle> {
        self.list.with(|l| {
            let mut titles: Vec<KeyObjectTitle> = Vec::new();
            for k in l {
                let same = k
                    .derived
                    .as_ref()
                    .is_some_and(|d| d.source_series == source_series && d.view.same_plane(view));
                if same && !titles.contains(&k.title) {
                    titles.push(k.title.clone());
                }
            }
            titles.sort_by_key(KeyObjectTitle::rank);
            titles
        })
    }

    fn change(&self, f: impl FnOnce(&mut Vec<KeyImage>)) {
        self.list.update(|l| {
            f(l);
            self.index.set_value(build_index(l));
        });
        self.version.update(|v| *v += 1);
    }

    /// The current title (tracked).
    pub fn title(&self) -> KeyObjectTitle {
        self.title.get()
    }

    pub fn title_untracked(&self) -> KeyObjectTitle {
        self.title.get_untracked()
    }

    /// Changes the current title, kept by this browser.
    pub fn set_title(&self, title: KeyObjectTitle) {
        save_title(&title);
        self.title.set(title);
    }

    /// The key images, in the order they were added (tracked).
    pub fn images(&self) -> Vec<KeyImage> {
        self.list.get()
    }

    pub fn images_untracked(&self) -> Vec<KeyImage> {
        self.list.get_untracked()
    }

    /// Number of key images (tracked).
    pub fn len(&self) -> usize {
        self.list.with(Vec::len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bumped by every change (tracked): for the draft's signature.
    pub fn version(&self) -> u64 {
        self.version.get()
    }

    pub fn get(&self, id: u32) -> Option<KeyImage> {
        self.list
            .with_untracked(|l| l.iter().find(|k| k.id == id).cloned())
    }

    /// Marks `image` with `title`, or unmarks it if it is marked with that
    /// title already (decision 3: another title marks it once more).
    pub fn toggle(&self, mut image: KeyImage, title: KeyObjectTitle) -> Toggled {
        image.title = title;
        let present = self
            .list
            .with_untracked(|l| l.iter().find(|k| k.same_mark(&image)).map(|k| k.id));
        match present {
            Some(id) => {
                self.remove(id);
                Toggled::Unmarked(id)
            }
            None => Toggled::Marked(self.insert(image)),
        }
    }

    fn insert(&self, mut image: KeyImage) -> u32 {
        let id = self.next_id.get_value();
        self.next_id.set_value(id + 1);
        image.id = id;
        self.change(|l| l.push(image));
        id
    }

    /// Adds `image` (its title kept) unless the same mark is there: its new
    /// id, `None` for a duplicate (a restored draft, a KOS loaded again).
    pub fn add(&self, image: KeyImage) -> Option<u32> {
        if self
            .list
            .with_untracked(|l| l.iter().any(|k| k.same_mark(&image)))
        {
            return None;
        }
        Some(self.insert(image))
    }

    /// [`KeyImageStore::add`] of each of `images` in one change (a restored
    /// draft): its new id, `None` for a duplicate (of the list or of an
    /// earlier one of `images`).
    pub fn add_all(&self, images: Vec<KeyImage>) -> Vec<Option<u32>> {
        let (ids, new) = self.fresh(images);
        let ids = ids.into_iter().map(|(id, new)| new.then_some(id)).collect();
        if !new.is_empty() {
            self.change(|l| l.extend(new));
        }
        ids
    }

    /// Ids for `images`: an existing mark's (`false`) or a new one's
    /// (`true`), and the new images with their ids. One pass over the list
    /// (a KOS may hold [`oxideviewer_core::kos::MAX_KEY_IMAGES`] images).
    fn fresh(&self, images: Vec<KeyImage>) -> (Vec<(u32, bool)>, Vec<KeyImage>) {
        let mut marks: HashMap<MarkKey, u32> = self
            .list
            .with_untracked(|l| l.iter().map(|k| (k.mark_key(), k.id)).collect());
        let mut next = self.next_id.get_value();
        let mut ids = Vec::with_capacity(images.len());
        let mut new = Vec::new();
        for mut image in images {
            let key = image.mark_key();
            match marks.get(&key) {
                Some(&id) => ids.push((id, false)),
                None => {
                    image.id = next;
                    next += 1;
                    marks.insert(key, image.id);
                    ids.push((image.id, true));
                    new.push(image);
                }
            }
        }
        self.next_id.set_value(next);
        (ids, new)
    }

    /// Gives key image `id` another title; when the image is already marked
    /// with that title, the two marks become one (`id` is removed). Whether
    /// `id` was there.
    pub fn retitle(&self, id: u32, title: KeyObjectTitle) -> bool {
        let Some(image) = self.get(id) else {
            return false;
        };
        let mut moved = image.clone();
        moved.title = title;
        let twin = self
            .list
            .with_untracked(|l| l.iter().any(|k| k.id != id && k.same_mark(&moved)));
        if twin {
            self.remove(id);
        } else if moved != image {
            self.change(|l| {
                if let Some(k) = l.iter_mut().find(|k| k.id == id) {
                    *k = moved;
                }
            });
        }
        true
    }

    pub fn remove(&self, id: u32) {
        if self.list.with_untracked(|l| l.iter().any(|k| k.id == id)) {
            self.change(|l| l.retain(|k| k.id != id));
        }
    }

    /// The titles instance `sop_uid` (frame `frame`) is marked with, in
    /// [`KeyObjectTitle::rank`] order (tracked; a lookup, never a scan): the
    /// frame's marks and the whole instance's (a multi-frame instance a KOS
    /// references without frames), each title once.
    pub fn on_image(&self, sop_uid: &str, frame: Option<u32>) -> Vec<KeyObjectTitle> {
        self.list.track();
        self.index.with_value(|index| {
            let Some(frames) = index.get(sop_uid) else {
                return Vec::new();
            };
            let mut titles: Vec<KeyObjectTitle> = Vec::new();
            for (_, t) in frames.iter().filter(|(f, _)| *f == frame || f.is_none()) {
                for t in t {
                    if !titles.contains(t) {
                        titles.push(t.clone());
                    }
                }
            }
            titles.sort_by_key(KeyObjectTitle::rank);
            titles
        })
    }

    /// Whether instance `sop_uid` (frame `frame`) is marked with `title`
    /// (tracked): that very mark, which `K` would remove (a whole-instance
    /// mark of a multi-frame instance is another one).
    pub fn has(&self, sop_uid: &str, frame: Option<u32>, title: &KeyObjectTitle) -> bool {
        self.list.track();
        self.index.with_value(|index| {
            index
                .get(sop_uid)
                .and_then(|frames| frames.iter().find(|(f, _)| *f == frame))
                .is_some_and(|(_, titles)| titles.contains(title))
        })
    }

    /// The key images `ids` are stored as they are now.
    pub fn mark_saved(&self, ids: &[u32]) {
        let ids: HashSet<u32> = ids.iter().copied().collect();
        let now: Vec<KeyImage> = self
            .list
            .with_untracked(|l| l.iter().filter(|k| ids.contains(&k.id)).cloned().collect());
        self.saved
            .update_value(|saved| saved.extend(now.into_iter().map(|k| (k.id, k))));
        self.version.try_update(|v| *v += 1);
    }

    /// Key images never stored, or retitled since (tracked).
    pub fn unsaved(&self) -> Vec<KeyImage> {
        self.version.track();
        self.list.with(|l| {
            self.saved.with_value(|saved| {
                l.iter()
                    .filter(|k| saved.get(&k.id) != Some(*k))
                    .cloned()
                    .collect()
            })
        })
    }

    /// Whether the store still exists (its workspace may be gone after an
    /// `await`).
    pub fn alive(&self) -> bool {
        self.list.try_with_untracked(|_| ()).is_some()
    }

    /// Adds key images read from the PACS (a KOS) as stored ones; a mark
    /// already in the list is not added twice (decision 6). The id of each
    /// of `images`, in order (an existing mark's for a duplicate).
    /// One change of the list and one index rebuild, whatever their number.
    pub fn load(&self, images: Vec<KeyImage>) -> LoadedKeys {
        let (ids, new) = self.fresh(images);
        let loaded = LoadedKeys {
            added: new.len(),
            ids: ids.into_iter().map(|(id, _)| id).collect(),
        };
        if !new.is_empty() {
            self.saved
                .update_value(|saved| saved.extend(new.iter().map(|k| (k.id, k.clone()))));
            self.change(|l| l.extend(new));
        }
        loaded
    }

    /// Key images stored as `written` (their state when they were encoded):
    /// one changed since stays unsaved.
    pub fn mark_stored(&self, written: &[KeyImage]) {
        self.saved
            .update_value(|saved| saved.extend(written.iter().map(|k| (k.id, k.clone()))));
        self.version.try_update(|v| *v += 1);
    }

    /// Whether a key image is not stored as it is (tracked; no copy).
    pub fn has_unsaved(&self) -> bool {
        self.version.track();
        self.list.with(|l| {
            self.saved
                .with_value(|saved| l.iter().any(|k| saved.get(&k.id) != Some(k)))
        })
    }
}

/// What [`KeyImageStore::load`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadedKeys {
    /// The id of each image given, in order.
    pub ids: Vec<u32>,
    /// How many were new.
    pub added: usize,
}

/// One KOS to write: its study, a title, its instance number and its images.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyDocument {
    /// The study of its images, where it is stored (BF-06 decision 5).
    pub study_uid: String,
    pub title: KeyObjectTitle,
    /// 1..n within its study's KO series.
    pub instance_number: i32,
    /// In the list's order ([`order_rows`]).
    pub images: Vec<KeyImage>,
}

/// What « Enregistrer » writes of the list (decision 1, BF-06 decision 5):
/// one document per (study, title), the studies in the order their first
/// image comes, each study's documents in [`KeyObjectTitle::rank`] order and
/// numbered 1..n; and what it cannot write.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToWrite {
    pub documents: Vec<KeyDocument>,
    /// Under a title outside CID 7010, which a KOS cannot carry.
    pub other_titles: Vec<KeyImage>,
    /// Under an IOCM rejection title (read from another writer's KO series):
    /// writing it again would issue a new rejection note, which a PACS that
    /// follows IOCM acts upon.
    pub rejections: Vec<KeyImage>,
    /// Read back without a place in the study ([`Unplaced`]), or without
    /// their series (the evidence of their KOS did not list them): a new
    /// document would carry references the viewer could not check.
    pub unplaced: Vec<KeyImage>,
}

impl ToWrite {
    /// The images written.
    pub fn images(&self) -> impl Iterator<Item = &KeyImage> {
        self.documents.iter().flat_map(|d| d.images.iter())
    }

    /// The studies written, in the documents' order.
    pub fn studies(&self) -> Vec<&str> {
        let mut studies: Vec<&str> = Vec::new();
        for d in &self.documents {
            if !studies.contains(&d.study_uid.as_str()) {
                studies.push(&d.study_uid);
            }
        }
        studies
    }
}

/// The documents « Enregistrer » writes of `list`.
pub fn documents_to_write(list: &[KeyImage]) -> ToWrite {
    let mut write = ToWrite::default();
    let mut ordered = list.to_vec();
    order_rows(&mut ordered);
    let mut groups: Vec<(String, KeyObjectTitle, Vec<KeyImage>)> = Vec::new();
    for k in ordered {
        if !k.title.is_cid_7010() {
            write.other_titles.push(k);
            continue;
        }
        if k.title.is_rejection() {
            write.rejections.push(k);
            continue;
        }
        let complete = [&k.study_uid, &k.series_uid, &k.sop_class_uid, &k.sop_uid]
            .iter()
            .all(|uid| !uid.trim().is_empty());
        if !complete || k.unplaced.is_some() {
            write.unplaced.push(k);
            continue;
        }
        let study = k.study_uid.trim().to_owned();
        match groups
            .iter_mut()
            .find(|(s, t, _)| *s == study && *t == k.title)
        {
            Some((_, _, images)) => images.push(k),
            None => groups.push((study, k.title.clone(), vec![k])),
        }
    }
    // Studies in the order their first image comes, then titles by rank.
    let mut studies: Vec<String> = Vec::new();
    for (s, _, _) in &groups {
        if !studies.contains(s) {
            studies.push(s.clone());
        }
    }
    groups.sort_by_key(|(s, t, _)| (studies.iter().position(|x| x == s), t.rank()));
    let mut numbers: HashMap<String, i32> = HashMap::new();
    write.documents = groups
        .into_iter()
        .map(|(study_uid, title, images)| {
            let n = numbers.entry(study_uid.clone()).or_insert(0);
            *n += 1;
            KeyDocument {
                study_uid,
                title,
                instance_number: *n,
                images,
            }
        })
        .collect();
    write
}

/// The instance each document of `write` copies its patient and study from,
/// given `found[i]`, the one read for `documents[i]` (the first of its images
/// whose metadata could be read): a document whose images could not be read
/// takes the source of another document **of its study**, never of another
/// study (its KOS would go there). An error when a study has none.
pub fn sources_within_study(
    write: &ToWrite,
    found: Vec<Option<InstanceMeta>>,
) -> Result<Vec<InstanceMeta>, String> {
    let by_study = |study: &str| {
        write
            .documents
            .iter()
            .zip(&found)
            .find(|(d, f)| d.study_uid == study && f.is_some())
            .and_then(|(_, f)| f.clone())
    };
    write
        .documents
        .iter()
        .zip(found.iter())
        .map(|(doc, f)| {
            f.clone()
                .or_else(|| by_study(&doc.study_uid))
                .ok_or_else(|| tr("aucune image de l'étude n'a pu être lue").to_owned())
        })
        .collect()
}

/// The KOS of one study, in one new KO series.
#[derive(Debug, Clone)]
pub struct KeySeries {
    pub study_uid: String,
    pub series_uid: String,
    /// (title, Part 10 file), in instance order.
    pub files: Vec<(KeyObjectTitle, Vec<u8>)>,
    /// The images its documents hold, as written.
    pub images: Vec<KeyImage>,
}

/// The KOS of one save: one series per study (BF-06 decision 5), in the
/// documents' order.
#[derive(Debug, Clone, Default)]
pub struct EncodedKeyObjects {
    pub series: Vec<KeySeries>,
}

impl EncodedKeyObjects {
    /// Every file, series after series.
    pub fn files(&self) -> impl Iterator<Item = &(KeyObjectTitle, Vec<u8>)> {
        self.series.iter().flat_map(|s| s.files.iter())
    }
}

/// Encodes `write`'s documents (`sources[i]`: the instance whose patient
/// and study `documents[i]` copies, [`sources_within_study`]) in one new
/// series per study, `options` giving their attributes; the instance
/// numbers are the documents'.
pub fn encode_documents(
    write: &ToWrite,
    description: &str,
    sources: &[InstanceMeta],
    options: &KosOptions,
) -> Result<EncodedKeyObjects, String> {
    let mut series: Vec<KeySeries> = Vec::new();
    for (i, doc) in write.documents.iter().enumerate() {
        let source = sources
            .get(i)
            .ok_or_else(|| tr("image source introuvable").to_owned())?;
        let mut options = options.clone();
        options.instance_number = doc.instance_number;
        let index = series.iter().position(|s| s.study_uid == doc.study_uid);
        match index {
            Some(i) => options.series_uid = series[i].series_uid.clone(),
            // Another study: a series of its own, never the first one's.
            None if !series.is_empty() => options.series_uid.clear(),
            None => {}
        }
        let refs: Vec<KeyImageRef> = doc.images.iter().map(KeyImage::to_ref).collect();
        let encoded = encode_kos(&doc.title, &refs, description, source, &options)
            .map_err(|e| e.to_string())?;
        let file = (doc.title.clone(), encoded.part10);
        match index {
            Some(i) => {
                series[i].files.push(file);
                series[i].images.extend(doc.images.iter().cloned());
            }
            None => series.push(KeySeries {
                study_uid: doc.study_uid.clone(),
                series_uid: encoded.series_uid,
                files: vec![file],
                images: doc.images.clone(),
            }),
        }
    }
    Ok(EncodedKeyObjects { series })
}

/// The key images of `doc` (read from the PACS in study `study_uid`), one
/// per frame of each reference, placed on the image series `stacks` of the
/// open studies `open` (decision 6, BF-06): on the series and slice holding
/// them in their study (the one their evidence names, else the KOS's), else
/// [`Unplaced::OutsideStudy`] for a study not open or
/// [`Unplaced::NotFound`]. A reference whose evidence names no series is
/// looked for in every stack of its study.
pub fn references_to_images(
    doc: &KosDocument,
    study_uid: &str,
    open: &[String],
    stacks: &[(SeriesSummary, Arc<ImageStack>)],
) -> Vec<KeyImage> {
    let source = KoSource {
        series_uid: doc.series_uid.clone(),
        sop_uid: doc.sop_uid.clone(),
    };
    let holds = |stack: &ImageStack, sop: &str| {
        stack
            .instances
            .iter()
            .position(|m| m.sop_instance_uid == sop)
    };
    let mut images = Vec::new();
    for r in &doc.images {
        let sop = r.image.sop_instance_uid.as_str();
        let image_study = if r.image.study_uid.is_empty() {
            study_uid
        } else {
            r.image.study_uid.as_str()
        };
        let outside = !open.iter().any(|s| s == image_study);
        // Its series as named, else any series of its study holding it.
        let found = (!outside)
            .then(|| {
                let of_study = stacks.iter().filter(|(s, _)| s.study_uid == image_study);
                of_study
                    .clone()
                    .filter(|(s, _)| s.series_uid == r.image.series_uid)
                    .chain(of_study)
                    .find_map(|(s, stack)| holds(stack, sop).map(|i| (s, stack, i)))
            })
            .flatten();
        let presentation = r.presentation.as_ref().map(|p| PresentationRef {
            series_uid: p.series_uid.clone(),
            sop_class_uid: p.sop_class_uid.clone(),
            sop_uid: p.sop_instance_uid.clone(),
        });
        let frames: Vec<Option<u32>> = if r.frames.is_empty() {
            vec![None]
        } else {
            r.frames.iter().copied().map(Some).collect()
        };
        for f in frames {
            let mut k = KeyImage {
                title: doc.title.clone(),
                study_uid: image_study.to_owned(),
                series_uid: r.image.series_uid.clone(),
                sop_class_uid: r.image.sop_class_uid.clone(),
                sop_uid: sop.to_owned(),
                frame: f,
                presentation: presentation.clone(),
                source: Some(source.clone()),
                ..KeyImage::default()
            };
            match found {
                Some((series, stack, instance)) => {
                    let meta = &stack.instances[instance];
                    // A single-frame image is the whole instance, as `image_key`
                    // keys it; a multi-frame one referenced without frames stays
                    // the whole instance (badge on every frame, written again
                    // without frames), shown at its first frame.
                    let multiframe = meta.pixel.as_ref().is_some_and(|p| p.number_of_frames > 1);
                    k.frame = if multiframe { f } else { None };
                    k.series_uid = series.series_uid.clone();
                    if k.sop_class_uid.is_empty() {
                        k.sop_class_uid = meta.sop_class_uid.clone();
                    }
                    k.series_number = series.series_number;
                    k.series_description = series.description.trim().to_owned();
                    k.slice = crate::reports::slice_of(stack, sop, k.frame.unwrap_or(1));
                    k.slices = Some(stack.len());
                }
                None => {
                    k.unplaced = Some(if outside {
                        Unplaced::OutsideStudy
                    } else {
                        Unplaced::NotFound
                    });
                }
            }
            images.push(k);
        }
    }
    images
}

/// Whether the « Mesures » tab exists (decision 8): with a measurement or
/// a key image, or while measurements or key images load, or to say why
/// they could not be read or stored.
pub fn measurements_tab(
    measurements: usize,
    key_images: usize,
    loading: bool,
    failed: bool,
) -> bool {
    measurements > 0 || key_images > 0 || loading || failed
}

/// The cell a jump to a key image of `series_uid` uses (decision 7): the
/// visible cell that shows it (the active one first), else the active cell
/// if it holds images (an empty cell or an MPR plane counts, `images`
/// tells), else `None` (the caller picks one, as a report link would).
pub fn jump_cell(
    cells: &[Option<String>],
    visible: usize,
    active: usize,
    series_uid: &str,
    images: impl Fn(&str) -> bool,
) -> Option<usize> {
    let shows = |c: usize| cells.get(c).and_then(Option::as_deref) == Some(series_uid);
    if shows(active) && active < visible {
        return Some(active);
    }
    if let Some(c) = (0..visible.min(cells.len())).find(|&c| shows(c)) {
        return Some(c);
    }
    let active_images = active < visible
        && cells
            .get(active)
            .is_some_and(|c| c.as_deref().is_none_or(&images));
    active_images.then_some(active)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::pr::{ImageSelector, PrKind};
    use oxideviewer_core::study::InstanceMeta;
    use serde_json::{Value, json};

    fn instance(sop: &str, z: f64, extra: Value) -> InstanceMeta {
        let mut ds = json!({
            "0020000D": {"vr": "UI", "Value": ["1.2"]},
            "0020000E": {"vr": "UI", "Value": ["1.2.3"]},
            "00080018": {"vr": "UI", "Value": [sop]},
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
            "00080060": {"vr": "CS", "Value": ["CT"]},
            "00200011": {"vr": "IS", "Value": [3]},
            "0008103E": {"vr": "LO", "Value": ["Thorax "]},
            "00280010": {"vr": "US", "Value": [4]},
            "00280011": {"vr": "US", "Value": [4]},
            "00280100": {"vr": "US", "Value": [16]},
            "00200032": {"vr": "DS", "Value": [0.0, 0.0, z]},
            "00200037": {"vr": "DS", "Value": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]},
            "00280030": {"vr": "DS", "Value": [1.0, 1.0]}
        });
        for (key, value) in extra.as_object().into_iter().flatten() {
            ds[key] = value.clone();
        }
        InstanceMeta::from_json(&DicomJson::from_value(ds).unwrap()).unwrap()
    }

    /// Axial slices `s.0`… 2 mm apart.
    fn stack(slices: usize) -> ImageStack {
        ImageStack::from_series(
            (0..slices)
                .map(|k| instance(&format!("s.{k}"), 2.0 * k as f64, json!({})))
                .collect(),
        )
    }

    /// One instance of `frames` frames 3 mm apart (an RT Dose).
    fn multiframe(frames: u32) -> ImageStack {
        let offsets: Vec<f64> = (0..frames).map(|k| 3.0 * f64::from(k)).collect();
        ImageStack::from_series(vec![instance(
            "dose.1",
            0.0,
            json!({
                "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.481.2"]},
                "00080060": {"vr": "CS", "Value": ["RTDOSE"]},
                "00280008": {"vr": "IS", "Value": [frames]},
                "3004000C": {"vr": "DS", "Value": offsets}
            }),
        )])
    }

    fn shown(stack: &ImageStack, slice: usize) -> Shown<'_> {
        Shown {
            stack,
            slice: Some(slice),
            view: ShownView::Native,
            slab: None,
            presentation: None,
        }
    }

    fn image(sop: &str, frame: Option<u32>) -> KeyImage {
        KeyImage {
            sop_uid: sop.into(),
            frame,
            ..Default::default()
        }
    }

    #[test]
    fn toggle_marks_then_unmarks_with_the_same_title() {
        let store = KeyImageStore::new();
        let id = match store.toggle(image("a", None), KeyObjectTitle::OfInterest) {
            Toggled::Marked(id) => id,
            other => panic!("{other:?}"),
        };
        assert_eq!(store.len(), 1);
        assert_eq!(store.on_image("a", None), vec![KeyObjectTitle::OfInterest]);
        assert_eq!(
            store.toggle(image("a", None), KeyObjectTitle::OfInterest),
            Toggled::Unmarked(id)
        );
        assert!(store.is_empty());
        assert!(store.on_image("a", None).is_empty());
    }

    #[test]
    fn another_title_marks_twice() {
        let store = KeyImageStore::new();
        store.toggle(image("a", None), KeyObjectTitle::ForTeaching);
        store.toggle(image("a", None), KeyObjectTitle::OfInterest);
        assert_eq!(store.len(), 2);
        // In menu order, whatever the order of marking.
        assert_eq!(
            store.on_image("a", None),
            vec![KeyObjectTitle::OfInterest, KeyObjectTitle::ForTeaching]
        );
        assert!(store.has("a", None, &KeyObjectTitle::ForTeaching));
        assert!(!store.has("a", None, &KeyObjectTitle::ForConference));
    }

    #[test]
    fn identity_is_instance_frame_title() {
        let store = KeyImageStore::new();
        let mut first = image("a", Some(2));
        first.slice = Some(4);
        store.toggle(first, KeyObjectTitle::OfInterest);
        // Another frame, another instance: other marks.
        store.toggle(image("a", Some(3)), KeyObjectTitle::OfInterest);
        store.toggle(image("b", Some(2)), KeyObjectTitle::OfInterest);
        assert_eq!(store.len(), 3);
        // The same instance, frame and title at another slice: the same mark.
        let mut again = image("a", Some(2));
        again.slice = Some(9);
        assert!(store.add(again.clone()).is_none());
        assert!(matches!(
            store.toggle(again, KeyObjectTitle::OfInterest),
            Toggled::Unmarked(_)
        ));
        assert_eq!(store.len(), 2);
        assert!(store.on_image("a", Some(2)).is_empty());
        assert_eq!(store.on_image("a", Some(3)).len(), 1);
        // Retitled onto an existing mark: one mark.
        let ids: Vec<u32> = store.images_untracked().iter().map(|k| k.id).collect();
        store.toggle(image("a", Some(3)), KeyObjectTitle::ForTeaching);
        assert_eq!(store.len(), 3);
        assert!(store.retitle(ids[0], KeyObjectTitle::ForTeaching));
        assert_eq!(store.len(), 2);
        assert_eq!(
            store.on_image("a", Some(3)),
            vec![KeyObjectTitle::ForTeaching]
        );
    }

    #[test]
    fn badge_follows_the_instance_not_the_slice() {
        let store = KeyImageStore::new();
        let marked = super::markable(&shown(&stack(5), 2)).unwrap();
        assert_eq!(marked.sop_uid, "s.2");
        store.toggle(marked, KeyObjectTitle::OfInterest);
        // The same series read again with a localizer first (set apart) and
        // the instances in another order: the badge is on the same instance,
        // at the slice it now holds.
        let mut instances: Vec<InstanceMeta> = (0..5)
            .rev()
            .map(|k| instance(&format!("s.{k}"), 2.0 * k as f64, json!({})))
            .collect();
        instances.insert(
            0,
            instance(
                "loc",
                0.0,
                json!({
                    "00080008": {"vr": "CS", "Value": ["ORIGINAL", "PRIMARY", "LOCALIZER"]},
                    "00200037": {"vr": "DS", "Value": [1.0, 0.0, 0.0, 0.0, 0.0, -1.0]}
                }),
            ),
        );
        let reread = ImageStack::from_series(instances);
        assert_eq!(reread.len(), 5);
        let shown_titles = |stack: &ImageStack, slice: usize| {
            let (sop, frame) = image_key(stack, slice).unwrap();
            store.on_image(&sop, frame)
        };
        let marked_at: Vec<usize> = (0..reread.len())
            .filter(|&i| !shown_titles(&reread, i).is_empty())
            .collect();
        assert_eq!(marked_at.len(), 1);
        assert_eq!(reread.meta(marked_at[0]).sop_instance_uid, "s.2");
    }

    #[test]
    fn unsaved_after_toggle_and_retitle_not_after_mark_saved() {
        let store = KeyImageStore::new();
        let v0 = store.version();
        let Toggled::Marked(a) = store.toggle(image("a", None), KeyObjectTitle::OfInterest) else {
            panic!()
        };
        let Toggled::Marked(b) = store.toggle(image("b", None), KeyObjectTitle::OfInterest) else {
            panic!()
        };
        assert!(store.version() > v0);
        assert_eq!(store.unsaved().len(), 2);
        store.mark_saved(&[a, b]);
        assert!(!store.has_unsaved());
        store.retitle(a, KeyObjectTitle::ForResearch);
        let unsaved: Vec<u32> = store.unsaved().iter().map(|k| k.id).collect();
        assert_eq!(unsaved, vec![a]);
        // Given its stored title back: saved as it was.
        store.retitle(a, KeyObjectTitle::OfInterest);
        assert!(!store.has_unsaved());
        // Loaded (added) then saved: not unsaved.
        let c = store.add(image("c", Some(1))).unwrap();
        assert_eq!(store.unsaved().len(), 1);
        store.mark_saved(&[c]);
        assert!(!store.has_unsaved());
        store.remove(b);
        assert!(!store.has_unsaved());
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn markable() {
        // A native slice: its instance, series, slice; no frame.
        let ct = stack(4);
        let k = super::markable(&shown(&ct, 1)).unwrap();
        assert_eq!(
            (k.sop_uid.as_str(), k.frame, k.slice, k.slices),
            ("s.1", None, Some(1), Some(4))
        );
        assert_eq!(
            (k.study_uid.as_str(), k.series_uid.as_str()),
            ("1.2", "1.2.3")
        );
        assert_eq!(k.sop_class_uid, "1.2.840.10008.5.1.4.1.1.2");
        assert_eq!(
            (k.series_number, k.series_description.as_str()),
            (Some(3), "Thorax")
        );
        assert_eq!(
            (k.slab, k.presentation.clone(), k.source.clone()),
            (None, None, None)
        );
        let r = k.to_ref();
        assert!(r.frames.is_empty() && r.presentation.is_none());
        assert_eq!(r.image.sop_instance_uid, "s.1");
        // A frame of a multi-frame instance: 1-based.
        let dose = multiframe(6);
        assert_eq!(dose.len(), 6);
        let k = super::markable(&shown(&dose, 4)).unwrap();
        assert_eq!((k.sop_uid.as_str(), k.frame), ("dose.1", Some(5)));
        assert_eq!(k.to_ref().frames, vec![5]);
        // An MPR plane: an image to make of its plane, in its source's study; a slide or a
        // 3D view: a capture.
        let mpr = Shown {
            view: ShownView::Mpr {
                base_series: "base",
                plane_name: "Coronal",
            },
            ..shown(&ct, 1)
        };
        let k = super::markable(&mpr).unwrap();
        assert!(k.sop_uid.is_empty());
        let d = k.derived.clone().unwrap();
        assert_eq!(d.source_series, "base");
        assert_eq!(
            d.view,
            DerivedView::Plane {
                plane: ct.plane(1).unwrap(),
                plane_name: "Coronal".into(),
                slab: None,
                centre: ct.plane(1).unwrap().pixel_to_world(
                    (f64::from(ct.meta(1).pixel.as_ref().unwrap().columns) - 1.0) / 2.0,
                    (f64::from(ct.meta(1).pixel.as_ref().unwrap().rows) - 1.0) / 2.0,
                ),
            }
        );
        assert_eq!((k.slice, k.slices), (Some(1), Some(ct.len())));
        assert_eq!(k.study_uid, ct.instances[0].study_uid);
        // The same plane is the same mark, another one is not.
        let again = super::markable(&mpr).unwrap();
        assert!(k.same_mark(&again));
        let next = super::markable(&Shown {
            slice: Some(2),
            ..mpr
        })
        .unwrap();
        assert!(!k.same_mark(&next));
        let slide = Shown {
            view: ShownView::Capture {
                source_series: "slide",
            },
            ..shown(&ct, 1)
        };
        let c = super::markable(&slide).unwrap();
        assert_eq!(c.derived.unwrap().view, DerivedView::Capture);
        let none = Shown {
            slice: None,
            ..shown(&ct, 1)
        };
        assert_eq!(super::markable(&none), Err(Refusal::NoImage));
        assert_eq!(super::markable(&shown(&ct, 9)), Err(Refusal::NoImage));
        // On a slab: the central image, with its note.
        let slab = Slab::new(SlabMode::Mip, 10.0);
        let k = super::markable(&Shown {
            slab,
            ..shown(&ct, 2)
        })
        .unwrap();
        assert_eq!((k.sop_uid.as_str(), k.slab), ("s.2", slab));
        assert_eq!(
            k.slab_note().as_deref(),
            // Natively in English.
            Some("central image of a MIP slab of 10 mm")
        );
        // The cell's PR goes with the image it references, not another.
        let pr = PresentationSummary {
            sop_instance_uid: "pr.1".into(),
            sop_class_uid: "1.2.840.10008.5.1.4.1.1.11.1".into(),
            series_uid: "pr".into(),
            kind: PrKind::Grayscale,
            label: String::new(),
            description: String::new(),
            creation_date: String::new(),
            creation_time: String::new(),
            creator: String::new(),
            instance_number: None,
            references: vec![ImageSelector {
                series_uid: "1.2.3".into(),
                sop_uid: "s.3".into(),
                frames: Vec::new(),
            }],
        };
        let with_pr = |slice| Shown {
            presentation: Some(&pr),
            ..shown(&ct, slice)
        };
        let k = super::markable(&with_pr(3)).unwrap();
        assert_eq!(
            k.presentation,
            Some(PresentationRef {
                series_uid: "pr".into(),
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.11.1".into(),
                sop_uid: "pr.1".into(),
            })
        );
        let p = k.to_ref().presentation.unwrap();
        assert_eq!(
            (
                p.study_uid.as_str(),
                p.series_uid.as_str(),
                p.sop_instance_uid.as_str()
            ),
            ("1.2", "pr", "pr.1")
        );
        assert_eq!(super::markable(&with_pr(1)).unwrap().presentation, None);
    }

    #[test]
    fn title_preference_falls_back_to_of_interest() {
        assert_eq!(title_from_stored(None), KeyObjectTitle::OfInterest);
        assert_eq!(title_from_stored(Some("")), KeyObjectTitle::OfInterest);
        assert_eq!(title_from_stored(Some("nimp")), KeyObjectTitle::OfInterest);
        // A CID 7010 title that is not offered (a rejection).
        assert_eq!(
            title_from_stored(Some("113001")),
            KeyObjectTitle::OfInterest
        );
        assert_eq!(
            title_from_stored(Some("113004")),
            KeyObjectTitle::ForTeaching
        );
        assert_eq!(
            title_from_stored(Some(&KeyObjectTitle::BestInSet.code().value)),
            KeyObjectTitle::BestInSet
        );
        // Natively there is no storage: « Of Interest ».
        assert_eq!(
            KeyImageStore::new().title_untracked(),
            KeyObjectTitle::OfInterest
        );
    }

    #[test]
    fn rows_are_sorted_by_series_slice_title() {
        let row = |id, number: Option<i32>, series: &str, slice: Option<usize>, title| KeyImage {
            id,
            series_number: number,
            series_uid: series.into(),
            slice,
            title,
            ..Default::default()
        };
        let mut rows = vec![
            row(1, None, "z", Some(0), KeyObjectTitle::OfInterest),
            row(2, Some(3), "c", Some(10), KeyObjectTitle::ForTeaching),
            row(3, Some(3), "c", Some(10), KeyObjectTitle::OfInterest),
            row(4, Some(3), "c", Some(2), KeyObjectTitle::ForTeaching),
            row(5, Some(1), "d", Some(40), KeyObjectTitle::BestInSet),
            row(6, Some(3), "c", None, KeyObjectTitle::OfInterest),
        ];
        order_rows(&mut rows);
        let ids: Vec<u32> = rows.iter().map(|k| k.id).collect();
        assert_eq!(ids, vec![5, 4, 3, 2, 6, 1]);
    }

    #[test]
    fn key_images_survive_a_json_round_trip() {
        let k = KeyImage {
            id: 7,
            title: KeyObjectTitle::ForConference,
            sop_uid: "a".into(),
            frame: Some(3),
            slab: Slab::new(SlabMode::Mean, 7.5),
            presentation: Some(PresentationRef::default()),
            source: Some(KoSource {
                series_uid: "ko".into(),
                sop_uid: "ko.1".into(),
            }),
            ..Default::default()
        };
        let text = serde_json::to_string(&k).unwrap();
        assert_eq!(serde_json::from_str::<KeyImage>(&text).unwrap(), k);
        // Fields missing from an older record take their default.
        let old: KeyImage = serde_json::from_str(r#"{"sop_uid":"b"}"#).unwrap();
        assert_eq!(
            (old.sop_uid.as_str(), old.title),
            ("b", KeyObjectTitle::OfInterest)
        );
    }

    #[test]
    fn titles_are_labelled() {
        use crate::i18n::{Lang, translate};
        assert_eq!(
            title_label(&KeyObjectTitle::ForConference),
            translate(Lang::En, "Pour la RCP")
        );
        assert_eq!(
            title_label(&KeyObjectTitle::RejectedForQualityReasons),
            "Rejected for Quality Reasons"
        );
        let labels: std::collections::HashSet<String> =
            KeyObjectTitle::offered().iter().map(title_label).collect();
        assert_eq!(labels.len(), KeyObjectTitle::offered().len());
        // No rejection is ever offered (the menus list the offered titles and
        // a row's own): a mark cannot be given one here.
        assert!(
            !KeyObjectTitle::offered()
                .iter()
                .any(KeyObjectTitle::is_rejection)
        );
        assert!(!title_from_stored(Some("113039")).is_rejection());
    }

    /// A complete key image of the test series (`stack`), slice `k`.
    fn written(k: usize, title: KeyObjectTitle) -> KeyImage {
        KeyImage {
            title,
            study_uid: "1.2".into(),
            series_uid: "1.2.3".into(),
            sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".into(),
            sop_uid: format!("s.{k}"),
            series_number: Some(3),
            slice: Some(k),
            ..Default::default()
        }
    }

    #[test]
    fn documents_to_write_groups_by_title_in_offered_order() {
        use oxideviewer_core::kos::decode_kos;
        use oxideviewer_core::seg::Code;
        let mut other = written(
            4,
            KeyObjectTitle::Other(Code::new("X1", "99LOCAL", "Local")),
        );
        other.id = 9;
        let mut lost = written(3, KeyObjectTitle::OfInterest);
        lost.series_uid.clear();
        // Read back without a place: complete UIDs, but not written again.
        let mut gone = written(4, KeyObjectTitle::OfInterest);
        gone.unplaced = Some(Unplaced::NotFound);
        let mut elsewhere = written(4, KeyObjectTitle::ForTeaching);
        elsewhere.study_uid = "9.9".into();
        elsewhere.unplaced = Some(Unplaced::OutsideStudy);
        let list = vec![
            written(2, KeyObjectTitle::ForTeaching),
            written(1, KeyObjectTitle::OfInterest),
            other,
            written(0, KeyObjectTitle::OfInterest),
            lost,
            gone,
            elsewhere,
            written(1, KeyObjectTitle::RejectedForQualityReasons),
            written(2, KeyObjectTitle::RejectedForPatientSafetyReasons),
            written(1, KeyObjectTitle::BestInSet),
        ];
        let write = documents_to_write(&list);
        let titles: Vec<&KeyObjectTitle> = write.documents.iter().map(|d| &d.title).collect();
        // No rejection note issued again.
        assert_eq!(
            titles,
            [
                &KeyObjectTitle::OfInterest,
                &KeyObjectTitle::ForTeaching,
                &KeyObjectTitle::BestInSet
            ]
        );
        let numbers: Vec<i32> = write.documents.iter().map(|d| d.instance_number).collect();
        assert_eq!(numbers, [1, 2, 3]);
        assert_eq!(write.rejections.len(), 2);
        assert!(write.rejections.iter().all(|k| k.title.is_rejection()));
        // Images in the list's order: slice 0 before slice 1.
        let first: Vec<&str> = write.documents[0]
            .images
            .iter()
            .map(|k| k.sop_uid.as_str())
            .collect();
        assert_eq!(first, ["s.0", "s.1"]);
        assert_eq!(write.other_titles.len(), 1);
        assert_eq!(write.unplaced.len(), 3);
        assert_eq!(write.images().count(), 4);

        let source = instance("s.0", 0.0, json!({}));
        let options = KosOptions {
            content_date: "20261123".into(),
            content_time: "101500".into(),
            ..KosOptions::default()
        };
        let encoded = encode_documents(
            &write,
            "Deux sphères",
            &[source.clone(), source.clone(), source],
            &options,
        )
        .unwrap();
        assert_eq!(encoded.series.len(), 1);
        let encoded = &encoded.series[0];
        assert_eq!(encoded.study_uid, "1.2");
        assert_eq!(encoded.images.len(), 4);
        assert_eq!(encoded.files.len(), 3);
        let docs: Vec<KosDocument> = encoded
            .files
            .iter()
            .map(|(_, bytes)| decode_kos(bytes).unwrap())
            .collect();
        // One new series, instances 1..n, a title each.
        assert!(!encoded.series_uid.is_empty());
        for (i, doc) in docs.iter().enumerate() {
            assert_eq!(doc.series_uid, encoded.series_uid);
            assert_eq!(doc.instance_number, Some(i as i32 + 1));
            assert_eq!(&doc.title, titles[i]);
            assert_eq!(doc.description.as_deref(), Some("Deux sphères"));
            assert_eq!(
                doc.series_number,
                Some(oxideviewer_core::kos::KOS_SERIES_NUMBER)
            );
        }
        // The evidence of each document: its own images.
        let evidence = |doc: &KosDocument| -> Vec<String> {
            let mut e: Vec<String> = doc
                .evidence
                .iter()
                .map(|e| e.sop_instance_uid.clone())
                .collect();
            e.sort();
            e
        };
        assert_eq!(evidence(&docs[0]), ["s.0", "s.1"]);
        assert_eq!(evidence(&docs[1]), ["s.2"]);
        assert_eq!(evidence(&docs[2]), ["s.1"]);
        // Nothing to write: refused by the core, said.
        assert!(encode_documents(&write, "", &[], &options).is_err());
    }

    #[test]
    fn key_objects_are_one_series_per_study() {
        use oxideviewer_core::kos::decode_kos;
        // The current study's images, then a prior's (study 7.7, patient P2).
        let on_prior = |k: usize, title| KeyImage {
            study_uid: "7.7".into(),
            series_uid: "7.7.3".into(),
            series_number: Some(1),
            ..written(k, title)
        };
        let list = vec![
            written(1, KeyObjectTitle::ForTeaching),
            on_prior(5, KeyObjectTitle::OfInterest),
            written(0, KeyObjectTitle::OfInterest),
            on_prior(6, KeyObjectTitle::OfInterest),
            on_prior(2, KeyObjectTitle::ForTeaching),
        ];
        let write = documents_to_write(&list);
        // One document per (study, title), numbered within its study.
        let docs: Vec<(&str, &KeyObjectTitle, i32, usize)> = write
            .documents
            .iter()
            .map(|d| {
                (
                    d.study_uid.as_str(),
                    &d.title,
                    d.instance_number,
                    d.images.len(),
                )
            })
            .collect();
        assert_eq!(
            docs,
            [
                ("7.7", &KeyObjectTitle::OfInterest, 1, 2),
                ("7.7", &KeyObjectTitle::ForTeaching, 2, 1),
                ("1.2", &KeyObjectTitle::OfInterest, 1, 1),
                ("1.2", &KeyObjectTitle::ForTeaching, 2, 1),
            ]
        );
        assert_eq!(write.studies(), ["7.7", "1.2"]);
        assert!(
            write
                .documents
                .iter()
                .all(|d| d.images.iter().all(|k| k.study_uid == d.study_uid))
        );
        // Each KOS copies the patient and study of an image of its own study.
        let current = instance(
            "s.0",
            0.0,
            json!({"00100020": {"vr": "LO", "Value": ["P2"]}}),
        );
        let prior = instance(
            "p.5",
            0.0,
            json!({
                "0020000D": {"vr": "UI", "Value": ["7.7"]},
                "0020000E": {"vr": "UI", "Value": ["7.7.3"]},
                "00100020": {"vr": "LO", "Value": ["P2"]}
            }),
        );
        // The prior's second document read no image: it takes its study's
        // first source, never the current study's.
        let found = vec![Some(prior.clone()), None, Some(current.clone()), None];
        let sources = sources_within_study(&write, found).unwrap();
        let studies: Vec<&str> = sources.iter().map(|m| m.study_uid.as_str()).collect();
        assert_eq!(studies, ["7.7", "7.7", "1.2", "1.2"]);
        // A study none of whose images could be read: refused.
        assert!(sources_within_study(&write, vec![None, None, Some(current), None]).is_err());
        let encoded = encode_documents(&write, "", &sources, &KosOptions::default()).unwrap();
        assert_eq!(encoded.series.len(), 2);
        let (a, b) = (&encoded.series[0], &encoded.series[1]);
        assert_ne!(a.series_uid, b.series_uid);
        assert_eq!((a.study_uid.as_str(), b.study_uid.as_str()), ("7.7", "1.2"));
        assert_eq!((a.images.len(), b.images.len()), (3, 2));
        assert_eq!(encoded.files().count(), 4);
        for series in &encoded.series {
            for (i, (_, bytes)) in series.files.iter().enumerate() {
                let doc = decode_kos(bytes).unwrap();
                assert_eq!(doc.series_uid, series.series_uid);
                assert_eq!(doc.study_uid, series.study_uid);
                assert_eq!(doc.instance_number, Some(i as i32 + 1));
                // Its references and evidence: its own study only.
                assert!(
                    doc.images
                        .iter()
                        .all(|r| r.image.study_uid == series.study_uid
                            || r.image.study_uid.is_empty())
                );
                assert!(doc.evidence.iter().all(|e| e.study_uid == series.study_uid));
            }
        }
    }

    #[test]
    fn presentation_goes_to_the_image_and_the_evidence() {
        use oxideviewer_core::kos::decode_kos;
        let mut k = written(2, KeyObjectTitle::ForTeaching);
        k.presentation = Some(PresentationRef {
            series_uid: "1.2.5".into(),
            sop_class_uid: "1.2.840.10008.5.1.4.1.1.11.1".into(),
            sop_uid: "pr.1".into(),
        });
        // A PR read without its series cannot be named by the evidence: left out.
        let mut unnamed = written(3, KeyObjectTitle::ForTeaching);
        unnamed.presentation = Some(PresentationRef {
            sop_uid: "pr.2".into(),
            ..Default::default()
        });
        let write = documents_to_write(&[k, unnamed]);
        let source = instance("s.0", 0.0, json!({}));
        let encoded = encode_documents(&write, "", &[source], &KosOptions::default()).unwrap();
        let doc = decode_kos(&encoded.series[0].files[0].1).unwrap();
        let pr = doc.images[0].presentation.as_ref().unwrap();
        assert_eq!(
            (pr.sop_instance_uid.as_str(), pr.series_uid.as_str()),
            ("pr.1", "1.2.5")
        );
        assert!(doc.images[1].presentation.is_none());
        assert!(doc.evidence.iter().any(|e| e.sop_instance_uid == "pr.1"));
        assert!(!doc.evidence.iter().any(|e| e.sop_instance_uid == "pr.2"));
        // Read back, the PR comes with the image.
        let images = references_to_images(
            &doc,
            "1.2",
            &open(),
            &[(series_summary("1.2.3"), Arc::new(stack(5)))],
        );
        assert_eq!(
            images[0].presentation.as_ref().map(|p| p.sop_uid.as_str()),
            Some("pr.1")
        );
        assert_eq!(
            images[0]
                .presentation
                .as_ref()
                .map(|p| p.series_uid.as_str()),
            Some("1.2.5")
        );
    }

    /// The open studies of the tests: the test study alone.
    fn open() -> Vec<String> {
        vec!["1.2".to_owned()]
    }

    fn series_summary(uid: &str) -> SeriesSummary {
        SeriesSummary {
            study_uid: "1.2".into(),
            series_uid: uid.into(),
            modality: "CT".into(),
            description: "Thorax ".into(),
            series_number: Some(3),
            num_instances: None,
            sop_classes: None,
        }
    }

    /// A KOS of the test study whose images are `refs`.
    fn kos_of(refs: Vec<KeyImageRef>) -> KosDocument {
        use oxideviewer_core::kos::decode_kos;
        let write = documents_to_write(&[written(0, KeyObjectTitle::OfInterest)]);
        let source = instance("s.0", 0.0, json!({}));
        let encoded = encode_documents(&write, "", &[source], &KosOptions::default()).unwrap();
        let mut doc = decode_kos(&encoded.series[0].files[0].1).unwrap();
        doc.images = refs;
        doc
    }

    fn reference(study: &str, series: &str, sop: &str, frames: Vec<u32>) -> KeyImageRef {
        KeyImageRef {
            image: Evidence {
                study_uid: study.into(),
                series_uid: series.into(),
                sop_class_uid: "1.2.840.10008.5.1.4.1.1.2".into(),
                sop_instance_uid: sop.into(),
            },
            frames,
            presentation: None,
        }
    }

    #[test]
    fn references_to_images_places_each_reference() {
        let offsets: Vec<f64> = (0..5).map(|k| 3.0 * f64::from(k)).collect();
        let dose = ImageStack::from_series(vec![instance(
            "dose.1",
            0.0,
            json!({
                "0020000E": {"vr": "UI", "Value": ["1.2.9"]},
                "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.481.2"]},
                "00080060": {"vr": "CS", "Value": ["RTDOSE"]},
                "00280008": {"vr": "IS", "Value": [5]},
                "3004000C": {"vr": "DS", "Value": offsets}
            }),
        )]);
        let mut dose_series = series_summary("1.2.9");
        dose_series.series_number = Some(10);
        dose_series.description = "Dose".into();
        let stacks = vec![
            (series_summary("1.2.3"), Arc::new(stack(5))),
            (dose_series, Arc::new(dose)),
        ];
        let doc = kos_of(vec![
            // An image of the study: its series and slice.
            reference("1.2", "1.2.3", "s.2", vec![]),
            // Of another study: listed, without a place.
            reference("9.9", "9.9.1", "x.1", vec![]),
            // Not in the study's series.
            reference("1.2", "1.2.3", "gone", vec![]),
            // Not listed by the evidence: found in the stack holding it; a
            // frame 1 of a single-frame image is the whole instance.
            reference("", "", "s.4", vec![1]),
            // Frames of a multi-frame instance: one key image each.
            reference("1.2", "1.2.9", "dose.1", vec![2, 4]),
            // The whole multi-frame instance: one key image, no frame.
            reference("1.2", "1.2.9", "dose.1", vec![]),
        ]);
        let images = references_to_images(&doc, "1.2", &open(), &stacks);
        assert_eq!(images.len(), 7);
        let placed = |k: &KeyImage| (k.series_uid.clone(), k.slice, k.frame, k.unplaced);
        assert_eq!(placed(&images[0]), ("1.2.3".into(), Some(2), None, None));
        assert_eq!(images[0].series_number, Some(3));
        assert_eq!(images[0].series_description, "Thorax");
        assert_eq!(images[0].slices, Some(5));
        assert_eq!(images[1].unplaced, Some(Unplaced::OutsideStudy));
        assert_eq!(images[1].study_uid, "9.9");
        assert_eq!(images[2].unplaced, Some(Unplaced::NotFound));
        assert_eq!(placed(&images[3]), ("1.2.3".into(), Some(4), None, None));
        assert_eq!(images[3].study_uid, "1.2");
        assert_eq!(placed(&images[4]), ("1.2.9".into(), Some(1), Some(2), None));
        assert_eq!(placed(&images[5]), ("1.2.9".into(), Some(3), Some(4), None));
        assert_eq!(images[5].series_number, Some(10));
        assert_eq!(placed(&images[6]), ("1.2.9".into(), Some(0), None, None));
        assert!(images[6].to_ref().frames.is_empty());
        // Each knows its document.
        assert!(
            images
                .iter()
                .all(|k| k.source.as_ref().is_some_and(|s| s.sop_uid == doc.sop_uid))
        );
        assert!(images.iter().all(|k| k.title == KeyObjectTitle::OfInterest));
    }

    #[test]
    fn references_are_placed_in_their_open_study_only() {
        // A prior (9.9) open beside the test study, holding the same SOP
        // Instance UIDs (faulty data) in a series of its own.
        let mut prior = series_summary("9.9.1");
        prior.study_uid = "9.9".into();
        let stacks = vec![
            (series_summary("1.2.3"), Arc::new(stack(5))),
            (prior, Arc::new(stack(5))),
        ];
        let doc = kos_of(vec![
            // An image of the open prior: placed on its series.
            reference("9.9", "9.9.1", "s.1", vec![]),
            // Not listed by the evidence: looked for in the KOS's study only.
            reference("", "", "s.3", vec![]),
            // Of a study not open.
            reference("7.7", "7.7.1", "s.2", vec![]),
        ]);
        let open = vec!["1.2".to_owned(), "9.9".to_owned()];
        let images = references_to_images(&doc, "1.2", &open, &stacks);
        assert_eq!(
            (images[0].series_uid.as_str(), images[0].unplaced),
            ("9.9.1", None)
        );
        assert_eq!(images[0].study_uid, "9.9");
        assert_eq!(
            (images[1].series_uid.as_str(), images[1].study_uid.as_str()),
            ("1.2.3", "1.2")
        );
        assert_eq!(images[2].unplaced, Some(Unplaced::OutsideStudy));
    }

    #[test]
    fn loaded_duplicates_are_skipped() {
        let store = KeyImageStore::new();
        let doc = kos_of(vec![
            reference("1.2", "1.2.3", "s.1", vec![]),
            reference("1.2", "1.2.3", "s.2", vec![]),
        ]);
        let stacks = [(series_summary("1.2.3"), Arc::new(stack(5)))];
        let first = store.load(references_to_images(&doc, "1.2", &open(), &stacks));
        assert_eq!(first.added, 2);
        assert_eq!(store.len(), 2);
        // The same KOS loaded again: nothing added, the same ids.
        let again = store.load(references_to_images(&doc, "1.2", &open(), &stacks));
        assert_eq!(again.added, 0);
        assert_eq!(again.ids, first.ids);
        assert_eq!(store.len(), 2);
        // Under another title, the same image is another mark.
        let mut teaching = doc.clone();
        teaching.title = KeyObjectTitle::ForTeaching;
        assert_eq!(
            store
                .load(references_to_images(&teaching, "1.2", &open(), &stacks))
                .added,
            2
        );
        assert_eq!(store.on_image("s.1", None).len(), 2);
    }

    #[test]
    fn loaded_images_are_saved_ones() {
        let store = KeyImageStore::new();
        let Toggled::Marked(mine) = store.toggle(image("s.1", None), KeyObjectTitle::OfInterest)
        else {
            panic!()
        };
        let doc = kos_of(vec![reference("1.2", "1.2.3", "s.3", vec![])]);
        let stacks = [(series_summary("1.2.3"), Arc::new(stack(5)))];
        let loaded = store.load(references_to_images(&doc, "1.2", &open(), &stacks));
        // Only the image marked here is unsaved.
        let unsaved: Vec<u32> = store.unsaved().iter().map(|k| k.id).collect();
        assert_eq!(unsaved, vec![mine]);
        // Retitled since: unsaved again.
        store.retitle(loaded.ids[0], KeyObjectTitle::ForResearch);
        assert_eq!(store.unsaved().len(), 2);
        // Stored as written: saved; changed after being written: not.
        let written_now = store.images_untracked();
        store.retitle(mine, KeyObjectTitle::BestInSet);
        store.mark_stored(&written_now);
        let unsaved: Vec<u32> = store.unsaved().iter().map(|k| k.id).collect();
        assert_eq!(unsaved, vec![mine]);
        assert!(store.alive());
    }

    #[test]
    fn measurements_tab_exists_with_key_images_only() {
        assert!(!measurements_tab(0, 0, false, false));
        assert!(measurements_tab(0, 1, false, false));
        assert!(measurements_tab(2, 0, false, false));
        // While a KOS or a report loads, or to say why it failed.
        assert!(measurements_tab(0, 0, true, false));
        assert!(measurements_tab(0, 0, false, true));
    }

    #[test]
    fn a_jump_goes_to_the_cell_showing_the_series() {
        let cells = vec![
            Some("ct".to_owned()),
            Some("sr:x".to_owned()),
            Some("mr".to_owned()),
            None,
        ];
        let images = |uid: &str| !uid.starts_with("sr:");
        // Shown in a visible cell: that one.
        assert_eq!(jump_cell(&cells, 4, 1, "mr", images), Some(2));
        assert_eq!(jump_cell(&cells, 4, 0, "ct", images), Some(0));
        // Not shown: the active cell if it holds images (or none).
        assert_eq!(jump_cell(&cells, 4, 0, "pt", images), Some(0));
        assert_eq!(jump_cell(&cells, 4, 3, "pt", images), Some(3));
        // A report or a document is not replaced.
        assert_eq!(jump_cell(&cells, 4, 1, "pt", images), None);
        // A hidden cell does not count.
        assert_eq!(jump_cell(&cells, 2, 0, "mr", images), Some(0));
    }

    #[test]
    fn a_whole_multiframe_instance_is_marked_on_every_frame() {
        let store = KeyImageStore::new();
        let dose = multiframe(4);
        let doc = kos_of(vec![reference("1.2", "1.2.3", "dose.1", vec![])]);
        let stacks = [(series_summary("1.2.3"), Arc::new(dose.clone()))];
        let loaded = store.load(references_to_images(&doc, "1.2", &open(), &stacks));
        assert_eq!(loaded.added, 1);
        let whole = store.get(loaded.ids[0]).unwrap();
        assert_eq!(whole.frame, None);
        // The badge on every frame.
        for slice in 0..dose.len() {
            let (sop, frame) = image_key(&dose, slice).unwrap();
            assert!(frame.is_some());
            assert_eq!(
                store.on_image(&sop, frame),
                vec![KeyObjectTitle::OfInterest]
            );
        }
        // `K` on a frame marks that frame: another mark, the badge's title once.
        let frame3 = super::markable(&shown(&dose, 2)).unwrap();
        assert_eq!(frame3.frame, Some(3));
        assert!(!store.has("dose.1", Some(3), &KeyObjectTitle::OfInterest));
        let Toggled::Marked(id) = store.toggle(frame3.clone(), KeyObjectTitle::OfInterest) else {
            panic!()
        };
        assert_eq!(store.len(), 2);
        assert_eq!(
            store.on_image("dose.1", Some(3)),
            vec![KeyObjectTitle::OfInterest]
        );
        // Unmarked again: the whole instance's mark stays.
        assert_eq!(
            store.toggle(frame3, KeyObjectTitle::OfInterest),
            Toggled::Unmarked(id)
        );
        assert_eq!(store.len(), 1);
        assert_eq!(
            store.on_image("dose.1", Some(3)),
            vec![KeyObjectTitle::OfInterest]
        );
        // Written again without frames: the same selection.
        let write = documents_to_write(&store.images_untracked());
        assert_eq!(write.documents.len(), 1);
        assert!(write.documents[0].images[0].to_ref().frames.is_empty());
    }

    /// Loads, marks and adds `n` images under several titles; the time it takes.
    fn load_key_images(n: usize) -> std::time::Duration {
        let store = KeyImageStore::new();
        let images = |title: KeyObjectTitle| -> Vec<KeyImage> {
            (0..n)
                .map(|i| KeyImage {
                    title: title.clone(),
                    sop_uid: format!("s.{i}"),
                    ..Default::default()
                })
                .collect()
        };
        let start = std::time::Instant::now();
        let first = store.load(images(KeyObjectTitle::OfInterest));
        assert_eq!(first.added, n);
        // Loaded again: nothing added, the same ids.
        let again = store.load(images(KeyObjectTitle::OfInterest));
        assert_eq!((again.added, &again.ids), (0, &first.ids));
        let teaching = store.load(images(KeyObjectTitle::ForTeaching));
        assert_eq!(teaching.added, n);
        assert!(!store.has_unsaved());
        assert_eq!(store.unsaved().len(), 0);
        store.mark_saved(&first.ids);
        store.mark_stored(&store.images_untracked());
        assert_eq!(store.len(), 2 * n);
        assert_eq!(store.on_image("s.7", None).len(), 2);
        let ids = store.add_all(images(KeyObjectTitle::BestInSet));
        assert!(ids.iter().all(Option::is_some));
        assert_eq!(store.unsaved().len(), n);
        start.elapsed()
    }

    /// Ten times the images take about ten times as long (11 to 13 measured), not a hundred (36 to
    /// 106 for the quadratic variants tried). The two sizes are timed one after the other, the
    /// shortest of each kept, so that neither the speed nor the load of the machine counts.
    #[test]
    fn loading_a_large_kos_is_linear() {
        const LARGEST_RATIO: u32 = 22;
        let n = oxideviewer_core::kos::MAX_KEY_IMAGES;
        let (mut small, mut large) = (std::time::Duration::MAX, std::time::Duration::MAX);
        for round in 1..=8 {
            small = small.min(load_key_images(n / 10));
            large = large.min(load_key_images(n));
            // Minutes when an index is rebuilt for each image: no need to repeat that.
            assert!(large < std::time::Duration::from_secs(30), "{large:?}");
            if round >= 3 && large < small * LARGEST_RATIO {
                return;
            }
        }
        panic!("{n} images in {large:?}, a tenth of them in {small:?}");
    }

    #[test]
    fn add_all_skips_duplicates() {
        let store = KeyImageStore::new();
        let a = store.add(image("a", None)).unwrap();
        let ids = store.add_all(vec![image("a", None), image("b", None), image("b", None)]);
        assert_eq!(ids[0], None);
        assert!(ids[1].is_some_and(|id| id != a));
        assert_eq!(ids[2], None);
        assert_eq!(store.len(), 2);
        assert_eq!(store.on_image("b", None), vec![KeyObjectTitle::OfInterest]);
        // Ids stay unique after a batch.
        let Toggled::Marked(c) = store.toggle(image("c", None), KeyObjectTitle::OfInterest) else {
            panic!()
        };
        assert!(c != a && Some(c) != ids[1]);
    }
}
