//! Left panel: one card per series with a thumbnail; cards are dragged onto
//! viewports or double-clicked to show the series in the active viewport
//! (a SEG series over the series it references, an ANN series loaded onto its
//! slide). No card carries a load button: the measurements of an SR are
//! loaded from its cell (`SrViewport`).
//! A bar at the bottom of the thumbnail shows the download of an opened series;
//! a button at its bottom left opens the series' DICOM tags.
//! A button of the panel's head shrinks the thumbnails (one row per series),
//! remembered in this browser; another folds the panel to a strip, and its
//! right edge is dragged to change its width (`side_panel`), both remembered.
//! The cards of the series shown in the viewports (the images of a cell and
//! what is drawn over them: fused PET, dose, SEG, RT structures, plan,
//! presentation state, annotations) have a light outline, in the accent
//! colour for those of the active viewport.
//! A series that refers to another one (a SEG to its CT, RT structures to their CT, a plan to
//! its structures, a dose to its plan, a presentation state, key images or a report to their
//! images) is listed under it, a step to the right (`series_tree`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::image::VoiWindow;
use oxideviewer_core::study::SeriesSummary;
use oxideviewer_dicomweb::DicomWebClient;
use wasm_bindgen::{Clamped, JsCast};
use web_sys::{CanvasRenderingContext2d, DragEvent, HtmlCanvasElement, ImageData, PointerEvent};

use crate::components::icons::{ToolIcon, panel_toggle_icon, tool_icon};
use crate::components::seg_loading::progress_bar;
use crate::components::side_panel::{
    PanelResizer, PanelSide, PanelWidth, store_collapsed, stored_collapsed, stored_width,
    width_style,
};
use crate::data::{
    FrameSyntax, SeriesStore, SlideData, retrieve_frame, series_pyramid, series_stack,
};
use crate::i18n::{tr, trf};
use crate::pages::viewer::{is_image_series, is_sr_series};
use crate::presentations::{PresentationStates, is_pr_series};
use crate::rtstruct::is_rtstruct_series;
use crate::seg_source::SegLoads;
use crate::studies::OpenStudies;

/// Where a series is shown: in the active viewport, or only in others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShownIn {
    Active,
    Other,
}

/// The series shown in the viewports, from what each visible cell shows
/// (`(active, series)`): `Active` for those of the active cell, else
/// `Other`.
pub fn shown_series<'a>(
    cells: impl IntoIterator<Item = (bool, &'a [String])>,
) -> BTreeMap<String, ShownIn> {
    let mut shown = BTreeMap::new();
    for (active, series) in cells {
        for uid in series {
            let place = if active {
                ShownIn::Active
            } else {
                ShownIn::Other
            };
            shown
                .entry(uid.clone())
                .and_modify(|p| {
                    if place == ShownIn::Active {
                        *p = ShownIn::Active;
                    }
                })
                .or_insert(place);
        }
    }
    shown
}

/// The deepest step a card is moved to the right (a dose under its plan, under its
/// structures, under their CT is 3).
const MAX_DEPTH_SHOWN: usize = 4;

/// Thumbnail side, in CSS pixels.
const THUMBNAIL_PX: u32 = 96;

/// `localStorage` key remembering whether the thumbnails are shrunk: `"1"`
/// shrunk, `"0"` large; absent, the default (shrunk).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
const COMPACT_KEY: &str = "oxideviewer.seriesThumbnailsCompact";

/// `localStorage` key remembering that the series panel is folded.
const COLLAPSED_KEY: &str = "oxideviewer.seriesPanelCollapsed";

/// `localStorage` key of the series panel's width, in CSS pixels.
const WIDTH_KEY: &str = "oxideviewer.seriesPanelWidth";

/// Width limits of the series panel.
const WIDTH: PanelWidth = PanelWidth {
    default: 220.0,
    min: 160.0,
    max: 640.0,
};

/// Whether the thumbnails are shrunk, from the value stored under
/// [`COMPACT_KEY`]: shrunk (one line per series) unless large ones were
/// chosen in this browser.
fn compact_from_stored(value: Option<&str>) -> bool {
    value != Some("0")
}

/// Whether the thumbnails are shrunk in this browser (the default).
fn stored_compact() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        let value = window()
            .local_storage()
            .ok()
            .flatten()
            .and_then(|s| s.get_item(COMPACT_KEY).ok().flatten());
        compact_from_stored(value.as_deref())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        compact_from_stored(None)
    }
}

/// Remembers in this browser whether the thumbnails are shrunk.
#[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))]
fn store_compact(compact: bool) {
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(storage) = window().local_storage().ok().flatten() {
            let _ = storage.set_item(COMPACT_KEY, if compact { "1" } else { "0" });
        }
    }
}

/// Icon of the size button: small tiles beside lines (shrink) while the
/// thumbnails are large, one large tile (enlarge) while they are shrunk.
fn size_icon(compact: Signal<bool>) -> impl IntoView {
    view! {
        <svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            {move || {
                if compact.get() {
                    view! {
                        <rect x="2" y="2" width="12" height="9" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.5" />
                        <path d="M2 14h12" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
                    }
                        .into_any()
                } else {
                    view! {
                        <rect x="1.5" y="2" width="4" height="4" rx="1" fill="none" stroke="currentColor" stroke-width="1.4" />
                        <rect x="1.5" y="10" width="4" height="4" rx="1" fill="none" stroke="currentColor" stroke-width="1.4" />
                        <path d="M8 4h6.5M8 12h6.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
                    }
                        .into_any()
                }
            }}
        </svg>
    }
}

/// RGBA pixels of the middle frame of a series.
type Rgba = (u32, u32, Vec<u8>);

/// Tiles of a slide's coarsest level put together for its thumbnail; more
/// than this, only the central one.
const MAX_THUMBNAIL_TILES: usize = 16;

/// The coarsest level of a slide (or its central tile), as one image.
async fn slide_thumbnail(
    client: &DicomWebClient,
    study_uid: &str,
    series_uid: &str,
    slide: &SlideData,
) -> Result<Rgba, String> {
    use oxideviewer_core::wsi::paste_rgba;
    let p = &slide.pyramid;
    let coarsest = p.coarsest();
    let level = &p.levels[coarsest];
    let mut ids = p.level_tiles(coarsest);
    if ids.len() > MAX_THUMBNAIL_TILES {
        let (cx, cy) = (level.tiles_across() / 2, level.tiles_down() / 2);
        ids = p
            .tile_id(coarsest, cx, cy)
            .map_or_else(|| ids[..1].to_vec(), |id| vec![id]);
    }
    // Area covered by the chosen tiles, in level pixels.
    let rects: Vec<_> = ids
        .iter()
        .filter_map(|&id| {
            let (_, col, row) = p.locate(id)?;
            Some((id, level.tile_rect(col, row)))
        })
        .collect();
    let x0 = rects.iter().map(|(_, r)| r.x).min().ok_or("lame vide")?;
    let y0 = rects.iter().map(|(_, r)| r.y).min().unwrap_or(0);
    let x1 = rects.iter().map(|(_, r)| r.x + r.width).max().unwrap_or(0);
    let y1 = rects.iter().map(|(_, r)| r.y + r.height).max().unwrap_or(0);
    let (w, h) = (x1 - x0, y1 - y0);
    let [r, g, b] = p.background;
    let mut rgba: Vec<u8> = std::iter::repeat_n([r, g, b, 255], (w * h) as usize)
        .flatten()
        .collect();
    let stored = FrameSyntax::default();
    for (id, rect) in rects {
        let Some(tile) = p.tile_ref(id) else { continue };
        let meta = slide.instance(tile.instance);
        let frame = retrieve_frame(
            client,
            study_uid,
            series_uid,
            meta,
            tile.frame,
            &stored,
            &|| {},
        )
        .await
        .map_err(|e| e.to_string())?
        .cropped(rect.width, rect.height);
        let voi = VoiWindow::from_min_max(f64::from(frame.min), f64::from(frame.max));
        let photometric = meta
            .pixel
            .as_ref()
            .map(|p| p.photometric.clone())
            .unwrap_or(oxideviewer_core::study::Photometric::Rgb);
        let pixels = frame.to_rgba(&voi, &photometric);
        paste_rgba(
            &mut rgba,
            w,
            h,
            &pixels,
            frame.width,
            rect.x - x0,
            rect.y - y0,
        );
    }
    Ok((w, h, rgba))
}

async fn middle_frame(
    client: DicomWebClient,
    study_uid: String,
    series_uid: String,
) -> Result<Rgba, String> {
    if let Some(slide) = series_pyramid(&client, &study_uid, &series_uid).await? {
        return slide_thumbnail(&client, &study_uid, &series_uid, &slide).await;
    }
    let stack = series_stack(&client, &study_uid, &series_uid).await?;
    if stack.is_empty() {
        return Err("aucune image".into());
    }
    let frame_ref = stack.frames[stack.len() / 2];
    let meta = &stack.instances[frame_ref.instance];
    let pixel = meta.pixel.as_ref().ok_or("pas de module pixel")?;
    // As the viewports do: in the stored syntax, decoded here, so the server
    // does not transcode a compressed image for a thumbnail.
    let frame = retrieve_frame(
        &client,
        &study_uid,
        &series_uid,
        meta,
        frame_ref.frame,
        &FrameSyntax::default(),
        &|| {},
    )
    .await
    .map_err(|e| e.to_string())?;
    let voi = meta
        .voi
        .first()
        .copied()
        .unwrap_or_else(|| VoiWindow::from_min_max(f64::from(frame.min), f64::from(frame.max)));
    let rgba = frame.to_rgba(&voi, &pixel.photometric);
    Ok((frame.width, frame.height, rgba))
}

/// Draws `rgba` centred in `canvas`, keeping its aspect ratio.
fn paint(canvas: &HtmlCanvasElement, (w, h, rgba): &Rgba) -> Option<()> {
    let source: HtmlCanvasElement = document().create_element("canvas").ok()?.dyn_into().ok()?;
    source.set_width(*w);
    source.set_height(*h);
    let data = ImageData::new_with_u8_clamped_array_and_sh(Clamped(rgba), *w, *h).ok()?;
    let ctx: CanvasRenderingContext2d = source.get_context("2d").ok()??.dyn_into().ok()?;
    ctx.put_image_data(&data, 0.0, 0.0).ok()?;
    let side = f64::from(canvas.width());
    let scale = side / f64::from((*w).max(*h));
    let (dw, dh) = (f64::from(*w) * scale, f64::from(*h) * scale);
    let target: CanvasRenderingContext2d = canvas.get_context("2d").ok()??.dyn_into().ok()?;
    target.set_fill_style_str("#000");
    target.fill_rect(0.0, 0.0, side, side);
    target
        .draw_image_with_html_canvas_element_and_dw_and_dh(
            &source,
            (side - dw) / 2.0,
            (side - dh) / 2.0,
            dw,
            dh,
        )
        .ok()
}

#[component]
fn Thumbnail(
    study_uid: String,
    series_uid: String,
    /// Frames settled and frames to load, while the series loads.
    progress: Signal<Option<(usize, usize)>>,
    /// Icon and word shown in place of the image when it cannot be drawn.
    fallback: Option<(&'static str, String)>,
) -> impl IntoView {
    let client = expect_context::<DicomWebClient>();
    let frame = LocalResource::new(move || {
        middle_frame(client.clone(), study_uid.clone(), series_uid.clone())
    });
    let canvas_ref = NodeRef::<html::Canvas>::new();
    let rendered = RwSignal::new(false);
    Effect::new(move |_| {
        if let (Some(Ok(rgba)), Some(canvas)) = (frame.get(), canvas_ref.get()) {
            rendered.set(paint(&canvas, &rgba).is_some());
        }
    });
    let side = (THUMBNAIL_PX * 2).to_string();
    let canvas = move || {
        view! {
            <canvas
                class="thumbnail"
                node_ref=canvas_ref
                width=side.clone()
                height=side.clone()
                data-testid="series-thumbnail"
                data-rendered=move || rendered.get().to_string()
                // Why it stays empty (a refused transcoding…).
                title=move || frame.with(|r| r.as_ref().and_then(|r| r.as_ref().err().cloned()))
            ></canvas>
        }
    };
    let picture = match fallback {
        // The canvas until the image is known not to come, then the icon (a memo: the canvas
        // is made once).
        Some((icon, word)) => {
            let failed = Memo::new(move |_| frame.with(|r| matches!(r, Some(Err(_)))));
            (move || {
                if failed.get() {
                    icon_tile(icon, &word).into_any()
                } else {
                    canvas().into_any()
                }
            })
            .into_any()
        }
        None => canvas().into_any(),
    };
    view! {
        {picture}
        {download_bar(progress)}
    }
}

/// The download of an opened series, at the bottom of its thumbnail.
fn download_bar(progress: Signal<Option<(usize, usize)>>) -> impl IntoView {
    move || {
        let (settled, total) = progress.get()?;
        let percent = (settled * 100).checked_div(total).unwrap_or(0);
        Some(view! {
            <div
                class="load-progress"
                role="progressbar"
                aria-valuemin="0"
                aria-valuemax="100"
                aria-valuenow=percent.to_string()
                title=trf(
                    "Chargement : {n} / {total} images",
                    &[("n", settled.to_string()), ("total", total.to_string())],
                )
                data-testid="series-progress"
                data-loaded=settled.to_string()
                data-total=total.to_string()
            >
                <div class="load-progress-fill" style:width=format!("{percent}%")></div>
            </div>
        })
    }
}

/// Picture of the series panel's tile of a modality drawn as an icon rather than an image or a
/// word: the file stem in `assets/thumbnails/` (copied to `thumbnails/` beside the style sheet,
/// whose `.thumbnail-icon.<stem>` rule draws it). RT Dose, PET and NM series are images, but
/// their middle frame in grey says little: they get their icon too. Other images (OT included)
/// keep their picture, [`OTHER_ICON`] standing in when it cannot be drawn.
fn thumbnail_icon(modality: &str) -> Option<&'static str> {
    match modality.trim() {
        "RTSTRUCT" => Some("rtstruct"),
        "SEG" => Some("seg"),
        "RTPLAN" => Some("rtplan"),
        "RTDOSE" => Some("rtdose"),
        "SR" => Some("sr"),
        "PT" => Some("pt"),
        "NM" => Some("nm"),
        "KO" => Some("ko"),
        "PR" => Some("pr"),
        "ANN" => Some("ann"),
        "DOC" => Some(DOC_ICON),
        "REG" => Some("reg"),
        _ => None,
    }
}

/// Icon of an encapsulated document, whatever its modality says (a PDF stored as OT).
const DOC_ICON: &str = "doc";

/// Icon of an OT series whose image cannot be drawn (no pixel data, a refused frame).
const OTHER_ICON: &str = "ot";

/// The tile of a modality drawn as an icon: the word above the picture, as for waveforms (the
/// tags button covers the bottom left corner).
fn icon_tile(icon: &'static str, modality: &str) -> impl IntoView {
    let long = modality.chars().count() > 5;
    view! {
        <div
            class="thumbnail placeholder icon-thumbnail"
            class:long=long
            data-testid="series-icon-thumbnail"
            data-icon=icon
        >
            <span>{modality.to_owned()}</span>
            <span class=format!("thumbnail-icon {icon}") aria-hidden="true"></span>
        </div>
    }
}

/// What a series' stack sets apart, for its card.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct StackApart {
    localizers: usize,
    videos: usize,
    /// Every image is a video (`data::is_video_stack`).
    video_series: bool,
    /// Length of its first video as the attributes say it, seconds.
    duration: Option<f64>,
}

impl StackApart {
    fn of(stack: &oxideviewer_core::stack::ImageStack) -> StackApart {
        StackApart {
            localizers: stack.localizers.len(),
            videos: stack.videos.len(),
            video_series: crate::data::is_video_stack(stack),
            duration: stack.videos.first().and_then(crate::video::duration_hint),
        }
    }
}

#[component]
fn SeriesCard(
    series: SeriesSummary,
    on_open: Callback<String>,
    on_open_seg: Callback<String>,
    on_load_ann: Callback<String>,
    on_load_ko: Callback<String>,
    on_tags: Callback<String>,
    opened: Signal<Vec<SeriesStore>>,
    presentations: PresentationStates,
    seg_loads: SegLoads,
    shown: Signal<BTreeMap<String, ShownIn>>,
    /// How many steps it is under the series it refers to (0: at the top level).
    depth: Signal<usize>,
) -> impl IntoView {
    let s = series;
    // Its own study: every request of the card (thumbnail, stack) goes there.
    let study_uid = s.study_uid.clone();
    let is_image = is_image_series(&s);
    let is_seg = s.modality == "SEG";
    let is_ann = s.modality == "ANN";
    // Key images: read into the « Mesures » tab (an empty series stays greyed).
    let is_ko = s.modality == "KO" && s.num_instances != Some(0);
    let is_sr = is_sr_series(&s);
    let is_doc = crate::documents::is_doc_series(&s);
    let is_pr = is_pr_series(&s);
    let is_rt = is_rtstruct_series(&s);
    let is_plan = crate::plans::is_rtplan_series(&s);
    let is_wave = crate::waveforms::is_waveform_series(&s);
    let uid = s.series_uid.clone();
    // A PR series whose metadata could not be read, or whose states are all
    // of classes the viewer cannot show.
    let pr_failed = {
        let uid = uid.clone();
        Signal::derive(move || is_pr && presentations.failed(&uid))
    };
    let pr_unsupported = {
        let uid = uid.clone();
        Signal::derive(move || is_pr && presentations.unsupported(&uid))
    };
    // Images, reports, documents, presentation states and RT structures
    // open in a cell.
    let displayable = move || {
        is_image
            || is_sr
            || is_doc
            || is_wave
            || is_rt
            || is_plan
            || (is_pr && !pr_failed.get() && !pr_unsupported.get())
    };
    let drag_uid = uid.clone();
    let open_uid = uid.clone();
    // The last press on the card was a finger's.
    let touch = StoredValue::new(false);
    let open = move || {
        if displayable() {
            on_open.run(open_uid.clone());
        } else if is_seg {
            // Over its series, on the first slice holding a segment.
            on_open_seg.run(open_uid.clone());
        } else if is_ann {
            on_load_ann.run(open_uid.clone());
        } else if is_ko {
            on_load_ko.run(open_uid.clone());
        }
    };
    let progress = {
        let uid = uid.clone();
        Signal::derive(move || {
            let store = opened.with(|list| list.iter().find(|s| s.series_uid() == uid).cloned());
            store?.progress()
        })
    };
    // Localizers and videos the stack set apart (`ImageStack::localizers`,
    // `ImageStack::videos`), told under the image count, and whether it is a
    // video series (a generic thumbnail, BF-13); the stack is the one of the
    // thumbnail, no new request.
    let apart = {
        let (client, study_uid, uid) = (
            expect_context::<DicomWebClient>(),
            study_uid.clone(),
            uid.clone(),
        );
        LocalResource::new(move || {
            let (client, study_uid, uid) = (client.clone(), study_uid.clone(), uid.clone());
            async move {
                if !is_image {
                    return StackApart::default();
                }
                let apart = series_stack(&client, &study_uid, &uid)
                    .await
                    .map_or(StackApart::default(), |stack| StackApart::of(&stack));
                // The video player is in the media cells' module: it comes
                // before the video is opened.
                if apart.videos > 0 {
                    crate::media_host::preload();
                }
                apart
            }
        })
    };
    let localizer_note = move || {
        let n = apart.get().map_or(0, |a| a.localizers);
        (n > 0).then(|| {
            let (label, title) = if n == 1 {
                (
                    tr("1 repérage à part").to_string(),
                    tr("Une image de repérage (LOCALIZER) est mise à part : la pile ne montre que les coupes de la série").to_string(),
                )
            } else {
                (
                    trf("{n} repérages à part", &[("n", n.to_string())]),
                    trf(
                        "{n} images de repérage (LOCALIZER) sont mises à part : la pile ne montre que les coupes de la série",
                        &[("n", n.to_string())],
                    ),
                )
            };
            view! {
                <span class="series-localizers" data-testid="series-localizers" data-count=n.to_string() title=title>
                    {label}
                </span>
            }
        })
    };
    let video_note = move || {
        let a = apart.get()?;
        (a.videos > 0 && !a.video_series).then(|| {
            let n = a.videos;
            let (label, title) = if n == 1 {
                (
                    tr("1 vidéo à part").to_string(),
                    tr("Une vidéo est mise à part : la pile ne montre que les images fixes de la série").to_string(),
                )
            } else {
                (
                    trf("{n} vidéos à part", &[("n", n.to_string())]),
                    trf(
                        "{n} vidéos sont mises à part : la pile ne montre que les images fixes de la série",
                        &[("n", n.to_string())],
                    ),
                )
            };
            view! {
                <span class="series-videos" data-testid="series-videos" data-count=n.to_string() title=title>
                    {label}
                </span>
            }
        })
    };
    // Modality names too long for the small tile of the shrunk view.
    let long_modality = s.modality.chars().count() > 5;
    let icon = if is_doc {
        Some(DOC_ICON)
    } else {
        thumbnail_icon(&s.modality)
    };
    let thumbnail = if let Some(icon) = icon {
        // The load of a SEG, while it runs; the download of an opened image series (RT Dose,
        // PET, NM).
        let seg_bar = {
            let uid = uid.clone();
            move || {
                if !is_seg {
                    return None;
                }
                seg_loads
                    .of(&uid)
                    .map(|p| progress_bar(p, "seg-card-progress"))
            }
        };
        view! {
            {icon_tile(icon, &s.modality)}
            {seg_bar}
            {download_bar(progress)}
        }
        .into_any()
    } else if is_image {
        let (study_uid, uid) = (study_uid.clone(), uid.clone());
        let other_icon = (s.modality.trim() == "OT").then_some((OTHER_ICON, s.modality.clone()));
        // A video series has no frame to draw: a generic « VIDÉO » tile, with
        // its length when the attributes give it.
        // A memo of the flag: the image thumbnail is never made twice (it
        // would ask its frame again).
        let video_series = Memo::new(move |_| apart.get().is_some_and(|a| a.video_series));
        let duration = move || {
            apart
                .get()
                .and_then(|a| a.duration)
                .map(|d| view! { <span class="thumbnail-duration">{crate::video::short_duration(d)}</span> })
        };
        (move || {
            if video_series.get() {
                view! {
                    <div class="thumbnail placeholder video" data-testid="series-video-thumbnail">
                        <span>{move || tr("VIDÉO")}</span>
                        {duration}
                    </div>
                }
                .into_any()
            } else {
                view! {
                    <Thumbnail
                        study_uid=study_uid.clone()
                        series_uid=uid.clone()
                        progress=progress
                        fallback=other_icon.clone()
                    />
                }
                .into_any()
            }
        })
        .into_any()
    } else if is_wave {
        // A generic tile: a tracing and « ECG », « AUDIO »…
        let word = crate::waveforms::thumbnail_word(&s.modality).to_owned();
        let long = word.chars().count() > 5;
        view! {
            <div
                class="thumbnail placeholder waveform-thumbnail"
                class:long=long
                data-testid="series-waveform-thumbnail"
            >
                {crate::components::icons::waveform_icon()}
                <span>{word}</span>
            </div>
        }
        .into_any()
    } else {
        view! { <div class="thumbnail placeholder" class:long=long_modality>{s.modality.clone()}</div> }.into_any()
    };
    // Tags of any series, displayable or not; a click or a double click on
    // the button neither opens the series nor reaches the card.
    let tags_uid = uid.clone();
    let tags_button = view! {
        <button
            type="button"
            class="series-tags"
            data-testid="series-tags"
            draggable="false"
            title=move || tr("Tags DICOM de la série")
            aria-label=move || tr("Tags DICOM de la série")
            on:click=move |ev| {
                ev.stop_propagation();
                on_tags.run(tags_uid.clone());
            }
            on:dblclick=|ev| ev.stop_propagation()
        >
            {tool_icon(ToolIcon::Tags)}
        </button>
    };
    let shown_in = {
        let uid = uid.clone();
        Memo::new(move |_| shown.with(|m| m.get(&uid).copied()))
    };
    // Its step under the series it refers to (`nested`, `data-depth`, `--depth`), set on the
    // node: the view macro takes no more attributes on this element.
    let card_ref = NodeRef::<html::Li>::new();
    Effect::new(move |_| {
        let depth = depth.get();
        let Some(li) = card_ref.get() else {
            return;
        };
        let _ = li.class_list().toggle_with_force("nested", depth > 0);
        let _ = li.set_attribute("data-depth", &depth.to_string());
        let el: &web_sys::HtmlElement = &li;
        let _ = el
            .style()
            .set_property("--depth", &depth.min(MAX_DEPTH_SHOWN).to_string());
    });
    view! {
        <li
            class="series-card"
            class:disabled=move || !displayable() && !is_seg && !is_ann && !is_ko
            class:shown=move || shown_in.get().is_some()
            class:shown-active=move || shown_in.get() == Some(ShownIn::Active)
            data-shown=move || match shown_in.get() {
                Some(ShownIn::Active) => "active",
                Some(ShownIn::Other) => "other",
                None => "no",
            }
            data-testid="series-card"
            data-series-uid=uid
            node_ref=card_ref
            data-displayable=move || displayable().to_string()
            // A SEG or an ANN is dropped on the cell that shows its series,
            // a KO on any cell (read into the list, the cell unchanged).
            draggable=move || (displayable() || is_seg || is_ann || is_ko).to_string()
            title=move || {
                tr(if is_sr {
                    "Rapport structuré : glisser vers un viewport ou double-cliquer"
                } else if is_doc {
                    "Document : glisser vers un viewport ou double-cliquer pour le lire"
                } else if is_pr && displayable() {
                    "État de présentation : glisser vers un viewport ou double-cliquer"
                } else if is_rt {
                    "Structures RT : glisser vers un viewport ou double-cliquer pour les voir sur leur série"
                } else if is_plan {
                    "Plan RT : double-cliquer pour le lire dans l'onglet « Plan »"
                } else if displayable() {
                    "Glisser vers un viewport ou double-cliquer"
                } else if is_seg {
                    "Segmentation : glisser vers un viewport ou double-cliquer pour l'ouvrir sur sa série"
                } else if is_ann {
                    "Annotations : glisser vers un viewport ou double-cliquer pour charger leurs zones et leurs mesures"
                } else if is_ko {
                    "Images clés : glisser vers un viewport ou double-cliquer pour les lire dans l'onglet « Mesures »"
                } else {
                    "Série non affichable"
                })
            }
            on:dragstart=move |ev: DragEvent| {
                if let Some(dt) = ev.data_transfer() {
                    let _ = dt.set_data("text/plain", &drag_uid);
                }
            }
            // A finger opens the card with a tap: a double tap is no
            // double click on every tablet, and a long press drags it.
            on:pointerdown=move |ev: PointerEvent| touch.set_value(ev.pointer_type() == "touch")
            on:click={
                let open = open.clone();
                move |_| {
                    if touch.get_value() {
                        open();
                    }
                }
            }
            on:dblclick=move |_| {
                if !touch.get_value() {
                    open();
                }
            }
        >
            <div class="thumbnail-frame">{thumbnail}{tags_button}</div>
            <div class="series-info">
                <div class="series-description">
                    {if s.description.is_empty() { tr("(sans description)").to_string() } else { s.description.clone() }}
                </div>
                <div class="series-meta">
                    {
                        let modality = s.modality.clone();
                        let number = s.series_number.map(|n| n.to_string()).unwrap_or_default();
                        let count = s.num_instances.map(|n| n.to_string()).unwrap_or_default();
                        move || format!("{modality} · S{number} · {count} {}", tr("im."))
                    }
                    {localizer_note}
                    {video_note}
                </div>
                {if is_pr {
                    view! {
                        <div class="series-flag" data-testid="series-flag">
                            {move || {
                                if pr_failed.get() {
                                    tr("Métadonnées indisponibles")
                                } else if pr_unsupported.get() {
                                    tr("Non pris en charge")
                                } else {
                                    ""
                                }
                            }}
                        </div>
                    }
                        .into_any()
                } else if !displayable() && !is_seg && !is_ann && !is_ko {
                    view! { <div class="series-flag">{move || tr("Non affichable")}</div> }.into_any()
                } else {
                    ().into_any()
                }}
            </div>
        </li>
    }
}

/// The section of study `uid` in the series panel (several studies open):
/// its head (role and date, description, series count, in the study's
/// colour) folds and unfolds the cards of its series.
#[component]
fn StudySection<C, V>(
    uid: String,
    series: Signal<Vec<SeriesSummary>>,
    unfolded: RwSignal<BTreeSet<String>>,
    card: C,
) -> impl IntoView
where
    C: Fn(SeriesSummary) -> V + Copy + Send + Sync + 'static,
    V: IntoView + 'static,
{
    let studies = expect_context::<OpenStudies>();
    let badge = {
        let uid = uid.clone();
        Memo::new(move |_| studies.badge_of(&uid))
    };
    let description = studies
        .summary_of(&uid)
        .map(|s| s.description)
        .unwrap_or_default();
    let mine = {
        let uid = uid.clone();
        Memo::new(move |_| {
            series
                .get()
                .into_iter()
                .filter(|s| s.study_uid == uid)
                .collect::<Vec<_>>()
        })
    };
    let open = {
        let uid = uid.clone();
        Memo::new(move |_| unfolded.with(|set| set.contains(&uid)))
    };
    let toggle = {
        let uid = uid.clone();
        move |_| {
            unfolded.update(|set| {
                if !set.remove(&uid) {
                    set.insert(uid.clone());
                }
            })
        }
    };
    let toggle_label = move || {
        tr(if open.get() {
            "Replier les séries de cet examen"
        } else {
            "Déplier les séries de cet examen"
        })
    };
    view! {
        <section
            class="series-study"
            data-testid=format!("series-study-{uid}")
            data-study-uid=uid.clone()
            data-role=move || badge.with(|b| b.as_ref().map_or("other", |b| b.role))
            data-study-colour=move || badge.with(|b| b.as_ref().map_or(0, |b| b.colour)).to_string()
            data-expanded=move || open.get().to_string()
        >
            <button
                class="series-study-head"
                data-testid=format!("series-study-toggle-{uid}")
                aria-expanded=move || open.get().to_string()
                title=toggle_label
                on:click=toggle
            >
                <span class="series-study-fold" aria-hidden="true">
                    {move || if open.get() { "▾" } else { "▸" }}
                </span>
                <span class="series-study-role" data-testid="series-study-role">
                    {move || badge.with(|b| b.as_ref().map(|b| b.text.clone()).unwrap_or_default())}
                </span>
                <span class="series-study-description">{description}</span>
                <span class="series-study-count">
                    {move || trf("{n} série(s)", &[("n", mine.with(Vec::len).to_string())])}
                </span>
            </button>
            {move || {
                open.get().then(|| {
                    view! {
                        <ul>
                            <For each=move || mine.get() key=|s| s.series_uid.clone() let:s>
                                {card(s)}
                            </For>
                        </ul>
                    }
                })
            }}
        </section>
    }
}

#[component]
pub fn SeriesPanel(
    /// The series of the open studies, each with its study (`study_uid`).
    series: Signal<Vec<SeriesSummary>>,
    /// Called with the series UID on double-click.
    on_open: Callback<String>,
    /// Called with the UID of a double-clicked SEG series.
    on_open_seg: Callback<String>,
    /// Called with the UID of a double-clicked ANN series to load its zones
    /// and measurements.
    on_load_ann: Callback<String>,
    /// Called with the UID of a double-clicked KO series to read its key
    /// images.
    on_load_ko: Callback<String>,
    /// Called with the series UID by the tags button of its thumbnail.
    on_tags: Callback<String>,
    /// Stores of the series opened in the viewer, whose loading is shown.
    opened: Signal<Vec<SeriesStore>>,
    /// Presentation states of the study, for the state of the PR cards.
    presentations: PresentationStates,
    /// SEG series being loaded, whose cards show a loading bar.
    seg_loads: SegLoads,
    /// Series shown in the viewports, whose cards are outlined.
    #[prop(into)]
    shown: Signal<BTreeMap<String, ShownIn>>,
    /// Shown at the top, under the panel's head: the priors panel (BF-06).
    #[prop(optional)]
    children: Option<Children>,
) -> impl IntoView {
    // Shrunk thumbnails: one row per series, the thumbnail beside its text.
    let compact = RwSignal::new(stored_compact());
    Effect::new(move |_| store_compact(compact.get()));
    let size_label = move || {
        tr(if compact.get() {
            "Agrandir les miniatures"
        } else {
            "Rétrécir les miniatures"
        })
    };
    // Folded to a strip holding only its fold button.
    let collapsed = RwSignal::new(stored_collapsed(COLLAPSED_KEY));
    Effect::new(move |_| store_collapsed(COLLAPSED_KEY, collapsed.get()));
    let width = RwSignal::new(stored_width(WIDTH_KEY, WIDTH));
    let toggle_label = move || {
        tr(if collapsed.get() {
            "Déplier le panneau"
        } else {
            "Replier le panneau"
        })
    };
    // What each series refers to (child → parent), read by QIDO once per series
    // (`series_tree::reference_fields`), and the list in the tree's order with each card's depth.
    // and the frame of reference of the series a PET goes under (`series_tree::frame_parent`).
    let references = RwSignal::new(HashMap::<String, String>::new());
    let frames = RwSignal::new(HashMap::<String, String>::new());
    let asked = StoredValue::new(HashSet::<String>::new());
    let asked_frames = StoredValue::new(HashSet::<String>::new());
    let client = expect_context::<DicomWebClient>();
    Effect::new({
        let client = client.clone();
        move |_| {
            for s in series.get() {
                if !crate::series_tree::reads_frame(&s.modality)
                    || asked_frames.try_update_value(|a| a.insert(s.series_uid.clone()))
                        != Some(true)
                {
                    continue;
                }
                let client = client.clone();
                leptos::task::spawn_local(async move {
                    let Ok(Some(first)) = client
                        .first_instance_with(&s.study_uid, &s.series_uid, "00200052")
                        .await
                    else {
                        return;
                    };
                    let frame = first
                        .raw
                        .str(dicom_dictionary_std::tags::FRAME_OF_REFERENCE_UID)
                        .map(|f| f.trim().to_owned())
                        .filter(|f| !f.is_empty());
                    if let Some(frame) = frame {
                        frames.try_update(|m| {
                            m.insert(s.series_uid.clone(), frame);
                        });
                    }
                });
            }
        }
    });
    Effect::new(move |_| {
        let list = series.get();
        for s in &list {
            let Some(fields) = crate::series_tree::reference_fields(&s.modality) else {
                continue;
            };
            if asked.try_update_value(|a| a.insert(s.series_uid.clone())) != Some(true) {
                continue;
            }
            let in_study: HashSet<String> = list
                .iter()
                .filter(|o| o.study_uid == s.study_uid && o.series_uid != s.series_uid)
                .map(|o| o.series_uid.clone())
                .collect();
            let (client, s) = (client.clone(), s.clone());
            leptos::task::spawn_local(async move {
                use crate::series_tree::{Reference, reference_of};
                let Ok(Some(first)) = client
                    .first_instance_with(&s.study_uid, &s.series_uid, fields)
                    .await
                else {
                    return;
                };
                let found = reference_of(&s.modality, &first.raw, |u| in_study.contains(u));
                let parent = match found {
                    Some(Reference::Series(uid)) => Some(uid),
                    Some(Reference::Instance(sop)) => client
                        .find_instance(&s.study_uid, &sop)
                        .await
                        .ok()
                        .flatten()
                        .map(|l| l.series_uid)
                        .filter(|uid| *uid != s.series_uid),
                    None => None,
                };
                if let Some(parent) = parent {
                    references.try_update(|m| {
                        m.insert(s.series_uid.clone(), parent);
                    });
                }
            });
        }
    });
    let nested = Memo::new(move |_| {
        let list = series.get();
        let all = references.with(|r| frames.with(|f| crate::series_tree::parents(&list, r, f)));
        {
            let p = &all;
            crate::series_tree::nest(&list, p)
                .into_iter()
                .map(|(i, depth)| (list[i].clone(), depth))
                .collect::<Vec<_>>()
        }
    });
    let ordered =
        Signal::derive(move || nested.get().into_iter().map(|(s, _)| s).collect::<Vec<_>>());
    let depths = Memo::new(move |_| {
        nested.with(|n| {
            n.iter()
                .map(|(s, d)| (s.series_uid.clone(), *d))
                .collect::<HashMap<_, _>>()
        })
    });
    let card = move |s: SeriesSummary| {
        let depth = {
            let uid = s.series_uid.clone();
            Signal::derive(move || depths.with(|d| d.get(&uid).copied().unwrap_or(0)))
        };
        view! {
            <SeriesCard
                series=s
                on_open=on_open
                on_open_seg=on_open_seg
                on_load_ann=on_load_ann
                on_load_ko=on_load_ko
                on_tags=on_tags
                opened=opened
                presentations=presentations
                seg_loads=seg_loads
                shown=shown
                depth=depth
            />
        }
    };
    // One study: the flat list of before. Several (BF-06): one section per
    // study, the current one unfolded, the others folded; the cards of a
    // folded section are not made, so their thumbnails are not downloaded.
    let studies = expect_context::<OpenStudies>();
    let several = Memo::new(move |_| studies.several());
    let uids = Memo::new(move |_| {
        studies
            .get()
            .iter()
            .map(|s| s.uid().to_owned())
            .collect::<Vec<_>>()
    });
    let unfolded = RwSignal::new(
        studies
            .current_uid()
            .into_iter()
            .collect::<BTreeSet<String>>(),
    );
    let list = move || {
        if several.get() {
            view! {
                <For each=move || uids.get() key=|uid| uid.clone() let:uid>
                    <StudySection uid=uid series=ordered unfolded=unfolded card=card />
                </For>
            }
            .into_any()
        } else {
            view! {
                <ul>
                    <For each=move || ordered.get() key=|s| s.series_uid.clone() let:s>
                        {card(s)}
                    </For>
                </ul>
            }
            .into_any()
        }
    };
    view! {
        <aside
            class="series-panel"
            class:compact=move || compact.get()
            class:collapsed=move || collapsed.get()
            style=width_style(width, collapsed.into())
            data-testid="series-panel"
            data-compact=move || compact.get().to_string()
            aria-label=move || tr("Séries")
        >
            <div class="series-panel-head">
                <h2>{move || tr("Séries")}</h2>
                <button
                    class="icon series-size-toggle"
                    data-testid="series-size-toggle"
                    aria-pressed=move || compact.get().to_string()
                    title=size_label
                    aria-label=size_label
                    on:click=move |_| compact.update(|c| *c = !*c)
                >
                    {size_icon(compact.into())}
                </button>
                <button
                    class="panel-toggle"
                    data-testid="series-panel-toggle"
                    aria-expanded=move || (!collapsed.get()).to_string()
                    title=toggle_label
                    aria-label=toggle_label
                    on:click=move |_| collapsed.update(|c| *c = !*c)
                >
                    {panel_toggle_icon()}
                </button>
            </div>
            {children.map(|c| c())}
            {list}
        </aside>
        <PanelResizer
            width=width
            side=PanelSide::Left
            limits=WIDTH
            storage_key=WIDTH_KEY
            collapsed=collapsed.into()
            testid="series-panel-resizer"
        />
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_are_shrunk_unless_large_ones_were_chosen() {
        // Nothing stored: the default, one line per series.
        assert!(compact_from_stored(None));
        assert!(compact_from_stored(Some("1")));
        assert!(!compact_from_stored(Some("0")));
        // Anything else is not a choice of large thumbnails.
        assert!(compact_from_stored(Some("")));
    }

    #[test]
    fn series_without_a_telling_image_get_an_icon_drawn_by_the_style_sheet() {
        let css = include_str!("../../style/main.css");
        let modalities = [
            "RTSTRUCT", "SEG", "RTPLAN", "RTDOSE", "SR", " SR ", "PT", "NM", "KO", "PR", "ANN",
            "DOC", "REG",
        ];
        let icons = modalities.map(|m| thumbnail_icon(m).expect(m));
        for icon in icons.into_iter().chain([OTHER_ICON, DOC_ICON]) {
            let file = format!(
                "{}/assets/thumbnails/{icon}.svg",
                env!("CARGO_MANIFEST_DIR")
            );
            let svg = std::fs::read_to_string(&file).expect(&file);
            assert!(
                svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""),
                "{file}"
            );
            assert!(
                css.contains(&format!(
                    ".thumbnail-icon.{icon} {{\n  background-image: url(\"thumbnails/{icon}.svg\");"
                )),
                "{icon}"
            );
        }
        // Images keep their own picture (OT's icon only when it cannot be drawn), waveforms their
        // tracing, other modalities their word.
        for modality in ["CT", "MR", "OT", "SM", "US", "ECG", "AU", "VIDEO", ""] {
            assert_eq!(thumbnail_icon(modality), None, "{modality}");
        }
    }

    #[test]
    fn series_of_the_active_cell_win() {
        let a = ["ct".to_owned(), "pt".to_owned()];
        let b = ["ct".to_owned(), "dose".to_owned()];
        let c: Vec<String> = Vec::new();
        let shown = shown_series([(false, &a[..]), (true, &b[..]), (false, &c[..])]);
        assert_eq!(shown.get("ct"), Some(&ShownIn::Active));
        assert_eq!(shown.get("dose"), Some(&ShownIn::Active));
        assert_eq!(shown.get("pt"), Some(&ShownIn::Other));
        assert_eq!(shown.len(), 3);
        assert!(shown_series([(true, &c[..])]).is_empty());
    }
}
