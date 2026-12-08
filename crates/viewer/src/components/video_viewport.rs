//! Grid cell of a video (BF-13, EF-13.1): the videos of a video series, or
//! those a mixed series sets apart (`video:<series>`), one instance at a
//! time (`video-instance`). The stream is fetched whole (`video_load`, a
//! progress bar meanwhile), indexed by `core::video`, its support asked of
//! the browser (`VideoDecoder.isConfigSupported`: a refusal is said, the
//! stream can still be downloaded), then decoded frame by frame by
//! WebCodecs (`video_codec::VideoSession`), or for MPEG-2 by the software
//! decoder of the worker that indexed it (`video_soft::SoftSession`), both
//! behind `video_codec::VideoBackend`, and drawn in a 2D canvas, fitted,
//! zoomed (×1 to ×8, wheel or pinch) and panned (drag). A play follows the
//! clock (`video::PlaybackClock`), never the decoder: when late, the newest
//! decoded frame shows and the others are counted as dropped.
//!
//! Keys (the workspace's listener hands them over, `VideoKeys`): Space,
//! ← → ↑ ↓, Home, End, `[` `]`, `R`. Image tools, MPR, 3D, reference lines,
//! synchronisation and windowing do nothing here.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use leptos::html;
use leptos::prelude::*;
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::video::{Container, Video, VideoIndex, VideoNote};
use send_wrapper::SendWrapper;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{
    CanvasRenderingContext2d, Element, HtmlCanvasElement, HtmlInputElement, PointerEvent,
    ResizeObserver, WheelEvent,
};

use crate::components::viewport::{device_pixel_ratio, now_ms, pointer_offset};
use crate::decode_worker::SoftwareDecoder;
use crate::download::{DownloadFile, save};
use crate::i18n::{tr, trf};
use crate::touch::{Gesture, TouchConfig, TouchTracker};
use crate::video::{
    PlaybackClock, SPEEDS, VideoKey, VideoView, download_mime, download_name, format_time,
    placement, speed_label, step_speed, zoom_at,
};
use crate::video_codec::{VideoBackend, VideoSession, check_support, open_frames};
use crate::video_load::{VideoFetch, fetch_video};
use crate::video_soft::SoftSession;

/// What takes a cell's keys, and its token.
type KeyHandler = (u64, Callback<VideoKey>);

/// The keys of the video cells, by cell: the workspace's key listener hands
/// the active cell's keys to its video viewport.
#[derive(Clone, Copy)]
pub struct VideoKeys(StoredValue<Vec<Option<KeyHandler>>>, StoredValue<u64>);

impl VideoKeys {
    pub fn new(cells: usize) -> VideoKeys {
        VideoKeys(StoredValue::new(vec![None; cells]), StoredValue::new(0))
    }

    /// What takes the keys of cell `cell`, when it shows a video.
    pub fn handler(&self, cell: usize) -> Option<Callback<VideoKey>> {
        self.0
            .try_with_value(|cells| cells.get(cell).copied().flatten().map(|(_, c)| c))
            .flatten()
    }

    /// Gives cell `cell`'s keys to `handler`; returns its token.
    pub fn take(&self, cell: usize, handler: Callback<VideoKey>) -> u64 {
        let token = self.1.get_value() + 1;
        self.1.set_value(token);
        self.0.update_value(|cells| {
            if let Some(slot) = cells.get_mut(cell) {
                *slot = Some((token, handler));
            }
        });
        token
    }

    /// Gives them back, unless another viewport of the cell took them since
    /// (a new one is made before the old one is cleaned up).
    pub fn release(&self, cell: usize, token: u64) {
        self.0.try_update_value(|cells| {
            if let Some(slot) = cells.get_mut(cell)
                && slot.is_some_and(|(t, _)| t == token)
            {
                *slot = None;
            }
        });
    }
}

/// Where the cell is with the instance it shows.
#[derive(Debug, Clone, PartialEq)]
enum Phase {
    /// No instance chosen yet (metadata loading).
    Waiting,
    /// The stream is being received: bytes so far, announced length.
    Loading {
        received: u64,
        total: Option<u64>,
    },
    /// It could not be fetched or indexed.
    Failed(String),
    /// The browser does not decode it.
    Unsupported(String),
    Ready,
}

impl Phase {
    fn support(&self) -> &'static str {
        match self {
            Phase::Ready => "yes",
            Phase::Unsupported(_) | Phase::Failed(_) => "no",
            Phase::Waiting | Phase::Loading { .. } => "pending",
        }
    }
}

/// The signals a play's animation frames read.
#[derive(Clone, Copy)]
struct Player {
    session: StoredValue<Option<SendWrapper<VideoBackend>>>,
    index: RwSignal<Option<Arc<VideoIndex>>>,
    clock: StoredValue<PlaybackClock>,
    playing: RwSignal<bool>,
    last_shown: StoredValue<Option<usize>>,
    dropped: RwSignal<u32>,
    /// An animation frame is scheduled.
    running: StoredValue<bool>,
    /// Bumped when the session's shown frame changes.
    version: RwSignal<u64>,
}

impl Player {
    fn session(&self) -> Option<VideoBackend> {
        self.session
            .try_with_value(|s| s.as_ref().map(|s| (**s).clone()))
            .flatten()
    }

    fn index(&self) -> Option<Arc<VideoIndex>> {
        self.index.try_get_untracked().flatten()
    }

    /// The frame shown, else the one asked for.
    fn current(&self) -> Option<usize> {
        let session = self.session()?;
        session.pending().or(session.shown().map(|(f, _)| f))
    }

    /// Animation frames while playing or while a frame is awaited.
    fn ensure_running(self) {
        if self.running.try_get_value() != Some(false) {
            return;
        }
        self.running.set_value(true);
        request_animation_frame(move || self.step());
    }

    fn step(self) {
        let (Some(session), Some(index)) = (self.session(), self.index()) else {
            self.running.try_set_value(false);
            return;
        };
        let now = now_ms();
        if self.playing.try_get_untracked() == Some(true) {
            let tick = self.clock.try_update_value(|c| c.tick(now));
            if let Some(tick) = tick {
                if tick.wrapped {
                    self.last_shown.set_value(None);
                }
                let due = index.frame_at_time(tick.position_us);
                let last = self.last_shown.get_value();
                let step = session.play_to(due, last, now);
                if let Some(f) = step.show {
                    self.last_shown.set_value(Some(f));
                    if step.dropped > 0 {
                        self.dropped.update(|d| *d += step.dropped);
                    }
                }
                if tick.ended {
                    self.playing.set(false);
                    session.seek(due, now);
                }
            }
        }
        session.poll(now);
        let again = self.playing.try_get_untracked() == Some(true) || session.pending().is_some();
        if again {
            request_animation_frame(move || self.step());
        } else {
            self.running.try_set_value(false);
        }
    }

    /// Goes to frame `frame`, playing on if it was.
    fn go_to(self, frame: usize) {
        let (Some(session), Some(index)) = (self.session(), self.index()) else {
            return;
        };
        if index.frames() == 0 {
            return;
        }
        let frame = frame.min(index.frames() - 1);
        let now = now_ms();
        let time = index.frame(frame).map_or(0.0, |u| u.time_us as f64);
        self.clock.update_value(|c| c.seek(time, now));
        self.last_shown.set_value(None);
        session.seek(frame, now);
        self.ensure_running();
    }

    /// One frame back or forth, paused.
    fn step_by(self, delta: i64) {
        let Some(index) = self.index() else {
            return;
        };
        self.pause();
        let current = self.current().unwrap_or(0) as i64;
        let last = index.frames().saturating_sub(1) as i64;
        self.go_to((current + delta).clamp(0, last) as usize);
    }

    fn play(self) {
        let (Some(session), Some(index)) = (self.session(), self.index()) else {
            return;
        };
        if index.frames() == 0 || self.playing.get_untracked() {
            return;
        }
        let now = now_ms();
        let shown = session.shown().map(|(f, _)| f).unwrap_or(0);
        let time = index.frame(shown).map_or(0.0, |u| u.time_us as f64);
        self.clock.update_value(|c| {
            c.seek(time, now);
            c.play(now);
        });
        // From the start again when it stood on the last frame.
        let at = self.clock.with_value(|c| c.position_us(now));
        self.last_shown
            .set_value((index.frame_at_time(at) == shown).then_some(shown));
        self.playing.set(true);
        self.ensure_running();
    }

    fn pause(self) {
        if !self.playing.get_untracked() {
            return;
        }
        let now = now_ms();
        self.clock.update_value(|c| c.pause(now));
        self.playing.set(false);
        // Paused on the frame shown.
        if let (Some(index), Some(session)) = (self.index(), self.session())
            && let Some((f, _)) = session.shown()
        {
            let time = index.frame(f).map_or(0.0, |u| u.time_us as f64);
            self.clock.update_value(|c| c.seek(time, now));
        }
    }

    fn toggle(self) {
        if self.playing.get_untracked() {
            self.pause();
        } else {
            self.play();
        }
    }
}

/// What a note of the index tells, and its test id.
fn note_text(note: &VideoNote) -> Option<(&'static str, String)> {
    Some(match note {
        VideoNote::IgnoredTracks { audio, other } => (
            "video-audio-ignored",
            match (audio, other) {
                (0, n) => trf("{n} piste(s) non vidéo non lue(s)", &[("n", n.to_string())]),
                (a, 0) => trf(
                    "Son non lu : {n} piste(s) audio ignorée(s)",
                    &[("n", a.to_string())],
                ),
                (a, n) => trf(
                    "Son non lu : {a} piste(s) audio et {n} autre(s) ignorée(s)",
                    &[("a", a.to_string()), ("n", n.to_string())],
                ),
            },
        ),
        VideoNote::FramesMismatch { declared, indexed } => (
            "video-frames-mismatch",
            trf(
                "Le fichier annonce {declared} images, le flux en a {indexed} : le flux fait foi",
                &[
                    ("declared", declared.to_string()),
                    ("indexed", indexed.to_string()),
                ],
            ),
        ),
        VideoNote::Truncated { complete } => (
            "video-truncated",
            trf(
                "Flux tronqué : {n} images complètes",
                &[("n", complete.to_string())],
            ),
        ),
        VideoNote::DefaultFrameRate => (
            "video-default-rate",
            tr("Cadence inconnue : 25 images par seconde supposées").to_owned(),
        ),
        VideoNote::CodecMismatch { syntax, stream } => (
            "video-codec-mismatch",
            trf(
                "La syntaxe de transfert annonce {syntax}, le flux est en {stream}",
                &[
                    ("syntax", syntax.name().to_owned()),
                    ("stream", stream.name().to_owned()),
                ],
            ),
        ),
        VideoNote::BaseViewOnly => (
            "video-base-view",
            tr("Vidéo stéréo : vue de base seule").to_owned(),
        ),
        VideoNote::FramePacked { .. } => (
            "video-frame-packed",
            tr("Vidéo 3D empaquetée : affichée telle que décodée").to_owned(),
        ),
        VideoNote::BeforeFirstKey { dropped } => (
            "video-before-key",
            trf(
                "{n} image(s) avant la première image clé ignorée(s)",
                &[("n", dropped.to_string())],
            ),
        ),
        VideoNote::PtsMissing { units } => (
            "video-pts-missing",
            trf(
                "{n} image(s) sans horodatage : ordre du flux",
                &[("n", units.to_string())],
            ),
        ),
    })
}

/// Zoom factor of one wheel event.
fn wheel_factor(delta_y: f64, mode: u32) -> f64 {
    let pixels = match mode {
        1 => delta_y * 16.0,
        2 => delta_y * 400.0,
        _ => delta_y,
    };
    (-pixels * 0.002).exp().clamp(0.5, 2.0)
}

/// What « Télécharger » saves.
struct Stream {
    data: Rc<Video>,
    /// The stream as received when it is not the index's bytes (a TS) or
    /// when it could not be indexed.
    raw: Option<(Vec<u8>, Option<Container>)>,
}

/// What the cell's listeners and its refresh read: signals and stored
/// values, all `Copy`.
#[derive(Clone, Copy)]
struct Cell {
    player: Player,
    speed: RwSignal<f64>,
    looping: RwSignal<bool>,
    view: RwSignal<VideoView>,
    selected: RwSignal<Option<String>>,
    instances: Signal<Vec<Arc<InstanceMeta>>>,
    stream: StoredValue<Option<SendWrapper<Stream>>>,
    /// Size of the stage, CSS pixels.
    size: RwSignal<(f64, f64)>,
    drag: StoredValue<Option<(f64, f64)>>,
    touches: StoredValue<TouchTracker>,
    on_key: Callback<VideoKey>,
    description: StoredValue<String>,
    allow_download: bool,
}

#[component]
pub fn VideoViewport(
    /// The videos of the series, once its metadata is in.
    #[prop(into)]
    instances: Signal<Vec<Arc<InstanceMeta>>>,
    /// How the stream is fetched (by the app).
    fetch: VideoFetch,
    index: usize,
    /// The cell shows the videos a mixed series sets apart (`video:`).
    apart: bool,
    series_description: String,
    allow_download: bool,
    debug: bool,
    keys: VideoKeys,
) -> impl IntoView {
    let selected = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let first = instances.with(|list| list.first().map(|m| m.sop_instance_uid.clone()));
        let known = instances.with(|list| {
            selected.with_untracked(|s| {
                s.as_ref()
                    .is_some_and(|s| list.iter().any(|m| &m.sop_instance_uid == s))
            })
        });
        if !known {
            selected.set(first);
        }
    });

    if debug {
        install_debug_hook();
    }
    let phase = RwSignal::new(Phase::Waiting);
    let player = Player {
        session: StoredValue::new(None),
        index: RwSignal::new(None),
        clock: StoredValue::new(PlaybackClock::new(1.0, 0.0)),
        playing: RwSignal::new(false),
        last_shown: StoredValue::new(None),
        dropped: RwSignal::new(0),
        running: StoredValue::new(false),
        version: RwSignal::new(0),
    };
    let speed = RwSignal::new(1.0f64);
    let looping = RwSignal::new(false);
    let view_state = RwSignal::new(VideoView::default());
    let stream = StoredValue::new(None::<SendWrapper<Stream>>);
    // Loads in flight: a result for an instance no longer chosen is dropped.
    let generation = StoredValue::new(0u64);

    let close_session = move || {
        player.playing.try_set(false);
        if let Some(session) = player.session() {
            session.close();
        }
        player.session.try_set_value(None);
        player.index.try_set(None);
        player.dropped.try_set(0);
        player.version.try_update(|v| *v += 1);
        stream.try_set_value(None);
    };

    // Each chosen instance is fetched, indexed, checked and opened.
    Effect::new({
        let fetch = fetch.clone();
        move |_| {
            let Some(sop) = selected.get() else {
                return;
            };
            let Some(meta) = instances.with_untracked(|list| {
                list.iter()
                    .find(|m| m.sop_instance_uid == sop)
                    .map(|m| (**m).clone())
            }) else {
                return;
            };
            close_session();
            let run = generation.get_value() + 1;
            generation.set_value(run);
            view_state.set(VideoView::default());
            phase.set(Phase::Loading {
                received: 0,
                total: None,
            });
            let fetch = fetch.clone();
            leptos::task::spawn_local(async move {
                load(
                    &fetch,
                    meta,
                    allow_download,
                    run,
                    generation,
                    phase,
                    player,
                    stream,
                )
                .await;
            });
        }
    });

    // Keys of the cell, while it is mounted.
    let on_key = Callback::new(move |key: VideoKey| {
        let frames = player.index().map_or(0, |i| i.frames());
        match key {
            VideoKey::PlayPause => player.toggle(),
            VideoKey::Previous => player.step_by(-1),
            VideoKey::Next => player.step_by(1),
            VideoKey::First => {
                player.pause();
                player.go_to(0);
            }
            VideoKey::Last => {
                player.pause();
                player.go_to(frames.saturating_sub(1));
            }
            VideoKey::Slower | VideoKey::Faster => {
                let next = step_speed(speed.get_untracked(), key == VideoKey::Faster);
                speed.set(next);
                player.clock.update_value(|c| c.set_speed(next, now_ms()));
            }
            VideoKey::Fit => view_state.set(VideoView::default()),
        }
    });
    let token = keys.take(index, on_key);

    let cell = Cell {
        player,
        speed,
        looping,
        view: view_state,
        selected,
        instances,
        stream,
        size: RwSignal::new((0.0, 0.0)),
        drag: StoredValue::new(None),
        touches: StoredValue::new(TouchTracker::new(TouchConfig::default())),
        on_key,
        description: StoredValue::new(series_description),
        allow_download,
    };

    // The cell's elements, built by hand once its root is in the page (a
    // `view!` of all of them would cost the app's module tens of kilobytes,
    // BF-13 point 6), and refreshed by one effect.
    let root_ref = NodeRef::<html::Div>::new();
    let ui = StoredValue::new(None::<SendWrapper<Ui>>);
    Effect::new(move |_| {
        let Some(root) = root_ref.get() else {
            return;
        };
        if ui.with_value(Option::is_none) {
            ui.set_value(Some(SendWrapper::new(Ui::build(&root, cell))));
        }
    });
    Effect::new(move |_| {
        // What the bar, the status and the attributes show.
        player.version.track();
        let state = Refresh {
            phase: phase.get(),
            playing: player.playing.get(),
            index: player.index.get(),
            speed: speed.get(),
            looping: looping.get(),
            dropped: player.dropped.get(),
            selected: selected.get(),
            instances: instances.get(),
            debug,
        };
        let has_stream = stream.with_value(Option::is_some);
        let picture = picture(cell);
        ui.with_value(|u| {
            if let Some(u) = u {
                u.refresh(&state, has_stream, picture, cell);
            }
        });
    });
    // Drawn again when the frame, the size or the view change.
    Effect::new(move |_| {
        let at = picture(cell);
        let (w, h) = cell.size.get();
        ui.with_value(|u| {
            if let Some(u) = u {
                u.draw(at, (w, h), player.session());
            }
        });
    });
    on_cleanup(move || {
        keys.release(index, token);
        generation.try_update_value(|g| *g += 1);
        close_session();
        ui.try_update_value(|u| {
            if let Some(u) = u.take() {
                u.observer.disconnect();
            }
        });
    });

    view! {
        <div
            class="video-viewport"
            class:apart=apart
            node_ref=root_ref
            data-testid="video-viewport"
            data-cell=index.to_string()
        ></div>
    }
}

/// Where the picture goes in the canvas (device pixels), tracked.
fn picture(cell: Cell) -> Option<(f64, f64, f64, f64)> {
    cell.player.version.track();
    let index = cell.player.index.get()?;
    let dpr = device_pixel_ratio();
    let (w, h) = cell.size.get();
    let frame = cell
        .player
        .session()
        .and_then(|s| s.shown().map(|(_, size)| size))
        .unwrap_or_else(|| index.display());
    let view = cell.view.get();
    let device = VideoView {
        zoom: view.zoom,
        pan: (view.pan.0 * dpr, view.pan.1 * dpr),
    };
    Some(placement(
        &device,
        (w * dpr, h * dpr),
        (f64::from(frame.0), f64::from(frame.1)),
    ))
}

/// What the refresh of the cell reads.
struct Refresh {
    phase: Phase,
    playing: bool,
    index: Option<Arc<VideoIndex>>,
    speed: f64,
    looping: bool,
    dropped: u32,
    selected: Option<String>,
    instances: Vec<Arc<InstanceMeta>>,
    debug: bool,
}

/// SVG path of a button of the bar (16 × 16 view box).
fn media_path(key: VideoKey, playing: bool) -> (&'static str, bool) {
    match key {
        VideoKey::PlayPause if playing => ("M4 3h2.5v10H4zM9.5 3H12v10H9.5z", true),
        VideoKey::PlayPause => ("M4.5 2.5v11l9-5.5z", true),
        VideoKey::First => ("M3 3v10M13 3v10L5.5 8z", true),
        VideoKey::Previous => ("M5 3v10M13 3L6.5 8l6.5 5z", true),
        VideoKey::Next => ("M11 3v10M3 3l6.5 5L3 13z", true),
        VideoKey::Last => ("M13 3v10M3 3v10l7.5-5z", true),
        VideoKey::Fit => (
            "M1.5 5.5v-4h4M10.5 1.5h4v4M14.5 10.5v4h-4M5.5 14.5h-4v-4",
            false,
        ),
        // The loop button.
        _ => (
            "M3 9V7.5A3 3 0 0 1 6 4.5h7M11 2.5l2 2-2 2M13 7v1.5a3 3 0 0 1-3 3H3M5 13.5l-2-2 2-2",
            false,
        ),
    }
}

fn svg(path: &str, filled: bool) -> String {
    format!(
        r#"<svg class="btn-icon" viewBox="0 0 16 16" width="16" height="16" aria-hidden="true"><path d="{path}" fill="{}" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
        if filled { "currentColor" } else { "none" }
    )
}

const DOWNLOAD_SVG: &str = r#"<svg class="btn-icon" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path d="M8 1.5v8.5M4.5 6.5L8 10l3.5-3.5M2 11v3h12v-3" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;

/// The cell's elements and the listeners that live as long as they do.
struct Ui {
    root: Element,
    title: Element,
    instance: Element,
    download: Element,
    canvas: HtmlCanvasElement,
    status: Element,
    buttons: Vec<(VideoKey, Element)>,
    play: Element,
    seek: HtmlInputElement,
    position: Element,
    speed: Element,
    looping: Element,
    notes: Element,
    /// The instances listed in the selector, and the notes shown.
    listed: RefCell<Vec<String>>,
    noted: RefCell<Vec<(&'static str, String)>>,
    observer: ResizeObserver,
    _listeners: Vec<Closure<dyn FnMut(web_sys::Event)>>,
    _resized: Closure<dyn FnMut()>,
}

fn element(tag: &str, class: &str) -> Element {
    let e = document()
        .create_element(tag)
        .expect("an element can be created");
    e.set_class_name(class);
    e
}

fn attr(e: &Element, name: &str, value: &str) {
    let _ = e.set_attribute(name, value);
}

/// Whether `e` has `class`.
fn toggle_class(e: &Element, class: &str, on: bool) {
    let _ = e.class_list().toggle_with_force(class, on);
}

impl Ui {
    fn build(root: &Element, cell: Cell) -> Ui {
        let mut listeners: Vec<Closure<dyn FnMut(web_sys::Event)>> = Vec::new();
        let mut listen = |target: &Element, event: &str, f: Box<dyn FnMut(web_sys::Event)>| {
            let closure = Closure::<dyn FnMut(web_sys::Event)>::new(f);
            let _ =
                target.add_event_listener_with_callback(event, closure.as_ref().unchecked_ref());
            listeners.push(closure);
        };
        // The bar: title, instance, download.
        let bar = element("div", "video-bar");
        let title = element("span", "video-title");
        let instance = element("select", "video-instance");
        attr(&instance, "data-testid", "video-instance");
        listen(
            &instance,
            "change",
            Box::new(move |ev| {
                let value = ev
                    .target()
                    .and_then(|t| js_sys::Reflect::get(&t, &"value".into()).ok())
                    .and_then(|v| v.as_string());
                cell.selected.set(value);
            }),
        );
        let download = element("button", "video-download");
        attr(&download, "data-testid", "video-download");
        listen(
            &download,
            "click",
            Box::new(move |_| {
                let description = cell.description.get_value();
                download_stream(
                    cell.stream,
                    &description,
                    cell.selected.get_untracked(),
                    cell.instances,
                );
            }),
        );
        let _ = bar.append_with_node_3(&title, &instance, &download);
        // The picture.
        let stage = element("div", "video-stage");
        let canvas: HtmlCanvasElement = element("canvas", "video-canvas").unchecked_into();
        attr(&canvas, "data-testid", "video-canvas");
        let status = element("div", "video-status");
        let _ = stage.append_with_node_2(&canvas, &status);
        listen(
            &stage,
            "dblclick",
            Box::new(move |_| cell.view.set(VideoView::default())),
        );
        listen(
            &stage,
            "wheel",
            Box::new(move |ev| {
                let ev: WheelEvent = ev.unchecked_into();
                ev.prevent_default();
                if ev.delta_y() == 0.0 {
                    return;
                }
                let factor = wheel_factor(ev.delta_y(), ev.delta_mode());
                let at = pointer_offset(&ev);
                let canvas = cell.size.get_untracked();
                cell.view.update(|v| *v = zoom_at(v, factor, at, canvas));
            }),
        );
        {
            let target = canvas.clone();
            listen(
                &canvas,
                "pointerdown",
                Box::new(move |ev| {
                    let ev: PointerEvent = ev.unchecked_into();
                    ev.prevent_default();
                    // The keys go to the cell again, not to a control of its
                    // bar (the slider would keep the arrows, Home, End, Space).
                    if let Some(focused) = document()
                        .active_element()
                        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
                    {
                        let _ = focused.blur();
                    }
                    let _ = target.set_pointer_capture(ev.pointer_id());
                    let at = pointer_offset(&ev);
                    if ev.pointer_type() == "touch" {
                        let mut out = Vec::new();
                        cell.touches
                            .update_value(|t| out = t.down(ev.pointer_id(), at, now_ms()));
                        gestures(cell, out);
                    } else {
                        cell.drag.set_value(Some(at));
                    }
                }),
            );
        }
        listen(
            &canvas,
            "pointermove",
            Box::new(move |ev| {
                let ev: PointerEvent = ev.unchecked_into();
                let at = pointer_offset(&ev);
                if ev.pointer_type() == "touch" {
                    let mut out = Vec::new();
                    cell.touches
                        .update_value(|t| out = t.moved(ev.pointer_id(), at, now_ms()));
                    gestures(cell, out);
                } else if let Some(from) = cell.drag.get_value() {
                    pan_by(cell, (at.0 - from.0, at.1 - from.1));
                    cell.drag.set_value(Some(at));
                }
            }),
        );
        for event in ["pointerup", "pointercancel"] {
            listen(
                &canvas,
                event,
                Box::new(move |ev| {
                    let ev: PointerEvent = ev.unchecked_into();
                    if ev.pointer_type() == "touch" {
                        let mut out = Vec::new();
                        cell.touches.update_value(|t| {
                            out = if ev.type_() == "pointercancel" {
                                t.cancel(ev.pointer_id(), now_ms())
                            } else {
                                t.up(ev.pointer_id(), pointer_offset(&ev), now_ms())
                            }
                        });
                        gestures(cell, out);
                    } else {
                        cell.drag.set_value(None);
                    }
                }),
            );
        }
        // The controls; their buttons never take the focus (Space and the
        // arrows stay the cell's).
        let controls = element("div", "video-controls");
        attr(&controls, "data-testid", "video-controls");
        let mut buttons = Vec::new();
        let mut button = |key: VideoKey, id: &str, class: &str| {
            let b = element("button", class);
            attr(&b, "data-testid", id);
            listen(&b, "mousedown", Box::new(|ev| ev.prevent_default()));
            listen(&b, "click", Box::new(move |_| cell.on_key.run(key)));
            let (path, filled) = media_path(key, false);
            b.set_inner_html(&svg(path, filled));
            buttons.push((key, b.clone()));
            b
        };
        let first = button(VideoKey::First, "video-first", "video-button");
        let prev = button(VideoKey::Previous, "video-prev", "video-button");
        let play = button(VideoKey::PlayPause, "video-play", "video-button video-play");
        let next = button(VideoKey::Next, "video-next", "video-button");
        let last = button(VideoKey::Last, "video-last", "video-button");
        let fit = button(VideoKey::Fit, "video-fit", "video-button");
        let seek: HtmlInputElement = element("input", "video-seek").unchecked_into();
        attr(&seek, "type", "range");
        attr(&seek, "min", "0");
        attr(&seek, "step", "1");
        attr(&seek, "data-testid", "video-seek");
        listen(
            &seek,
            "input",
            Box::new(move |ev| {
                let value = ev
                    .target()
                    .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                    .and_then(|i| i.value().parse::<usize>().ok());
                if let Some(frame) = value {
                    cell.player.go_to(frame);
                }
            }),
        );
        let position = element("span", "video-position");
        attr(&position, "data-testid", "video-position");
        let speed = element("select", "video-speed");
        attr(&speed, "data-testid", "video-speed");
        for s in SPEEDS {
            let option = element("option", "");
            attr(&option, "value", &s.to_string());
            option.set_text_content(Some(&speed_label(s, crate::i18n::lang())));
            let _ = speed.append_child(&option);
        }
        listen(
            &speed,
            "change",
            Box::new(move |ev| {
                let value = ev
                    .target()
                    .and_then(|t| js_sys::Reflect::get(&t, &"value".into()).ok())
                    .and_then(|v| v.as_string())
                    .and_then(|v| v.parse::<f64>().ok());
                if let Some(value) = value {
                    cell.speed.set(value);
                    cell.player
                        .clock
                        .update_value(|c| c.set_speed(value, now_ms()));
                }
            }),
        );
        let looping = element("button", "video-button video-loop");
        attr(&looping, "data-testid", "video-loop");
        let (path, filled) = media_path(VideoKey::Slower, false);
        looping.set_inner_html(&svg(path, filled));
        listen(&looping, "mousedown", Box::new(|ev| ev.prevent_default()));
        listen(
            &looping,
            "click",
            Box::new(move |_| {
                let on = !cell.looping.get_untracked();
                cell.looping.set(on);
                cell.player
                    .clock
                    .update_value(|c| c.set_looping(on, now_ms()));
            }),
        );
        for e in [&first, &prev, &play, &next, &last] {
            let _ = controls.append_child(e);
        }
        let _ = controls.append_with_node_5(&seek, &position, &speed, &looping, &fit);
        let notes = element("div", "video-notes");
        let _ = root.append_with_node_4(&bar, &stage, &controls, &notes);
        // The stage's size, kept by a ResizeObserver.
        let watched = stage.clone();
        let resized = Closure::<dyn FnMut()>::new(move || {
            let css = (
                f64::from(watched.client_width()),
                f64::from(watched.client_height()),
            );
            if css != cell.size.get_untracked() {
                cell.size.set(css);
            }
        });
        let observer = ResizeObserver::new(resized.as_ref().unchecked_ref())
            .expect("a ResizeObserver can be made");
        observer.observe(&stage);
        Ui {
            root: root.clone(),
            title,
            instance,
            download,
            canvas,
            status,
            buttons,
            play,
            seek,
            position,
            speed,
            looping,
            notes,
            listed: RefCell::new(Vec::new()),
            noted: RefCell::new(Vec::new()),
            observer,
            _listeners: listeners,
            _resized: resized,
        }
    }

    /// Shows `state`.
    fn refresh(
        &self,
        state: &Refresh,
        has_stream: bool,
        picture: Option<(f64, f64, f64, f64)>,
        cell: Cell,
    ) {
        let ready = state.phase == Phase::Ready;
        let session = cell.player.session();
        let shown = session.as_ref().and_then(VideoBackend::shown);
        let frames = state.index.as_ref().map_or(0, |i| i.frames());
        // Bar.
        let description = cell.description.get_value();
        let title = if description.trim().is_empty() {
            tr("Vidéo").to_owned()
        } else {
            description
        };
        self.title.set_text_content(Some(&title));
        attr(&self.title, "title", &title);
        let uids: Vec<String> = state
            .instances
            .iter()
            .map(|m| m.sop_instance_uid.clone())
            .collect();
        if *self.listed.borrow() != uids {
            self.instance.set_inner_html("");
            for (k, m) in state.instances.iter().enumerate() {
                let option = element("option", "");
                attr(&option, "value", &m.sop_instance_uid);
                let n = m
                    .instance_number
                    .map_or((k + 1).to_string(), |n| n.to_string());
                option.set_text_content(Some(&trf("Vidéo {n}", &[("n", n)])));
                let _ = self.instance.append_child(&option);
            }
            *self.listed.borrow_mut() = uids.clone();
        }
        toggle_class(&self.instance, "hidden", uids.len() < 2);
        attr(&self.instance, "title", tr("Instance de la vidéo"));
        if let Some(sop) = &state.selected {
            let _ = js_sys::Reflect::set(&self.instance, &"value".into(), &sop.into());
        }
        let downloadable = cell.allow_download
            && has_stream
            && matches!(
                state.phase,
                Phase::Ready | Phase::Unsupported(_) | Phase::Failed(_)
            );
        toggle_class(&self.download, "hidden", !downloadable);
        attr(
            &self.download,
            "title",
            tr("Enregistrer la vidéo sur cet ordinateur"),
        );
        self.download
            .set_inner_html(&format!("{DOWNLOAD_SVG}<span>{}</span>", tr("Télécharger")));
        // Status over the picture.
        let (class, id, text, percent) = match &state.phase {
            Phase::Waiting => ("", "", tr("Chargement de la série…").to_owned(), None),
            Phase::Loading { received, total } => {
                let mb = |b: u64| crate::i18n::decimal(&format!("{:.1}", b as f64 / 1_048_576.0));
                let text = match total {
                    Some(t) => trf(
                        "Téléchargement de la vidéo : {n} / {total} Mo",
                        &[("n", mb(*received)), ("total", mb(*t))],
                    ),
                    None => trf(
                        "Téléchargement de la vidéo : {n} Mo",
                        &[("n", mb(*received))],
                    ),
                };
                let percent = total
                    .filter(|t| *t > 0)
                    .map(|t| (received.saturating_mul(100) / t).min(100));
                ("video-progress", "video-progress", text, Some(percent))
            }
            Phase::Failed(why) => ("video-error", "video-error", why.clone(), None),
            Phase::Unsupported(why) => {
                ("video-unsupported", "video-unsupported", why.clone(), None)
            }
            Phase::Ready => match session.as_ref().and_then(VideoBackend::error) {
                Some(e) => (
                    "video-error",
                    "video-error",
                    trf("Erreur du décodeur vidéo : {e}", &[("e", e)]),
                    None,
                ),
                None => ("", "", String::new(), None),
            },
        };
        self.status.set_class_name(&format!("video-status {class}"));
        toggle_class(&self.status, "hidden", text.is_empty());
        if id.is_empty() {
            let _ = self.status.remove_attribute("data-testid");
        } else {
            attr(&self.status, "data-testid", id);
        }
        self.status.set_inner_html("");
        let line = element("span", "");
        line.set_text_content(Some(&text));
        let _ = self.status.append_child(&line);
        if let Some(percent) = percent {
            attr(&self.status, "role", "progressbar");
            let bar = element("div", "load-progress");
            toggle_class(&bar, "indeterminate", percent.is_none());
            let fill = element("div", "load-progress-fill");
            if let Some(p) = percent {
                attr(&fill, "style", &format!("width: {p}%"));
                attr(&self.status, "aria-valuenow", &p.to_string());
            }
            let _ = bar.append_child(&fill);
            let _ = self.status.append_child(&bar);
        } else {
            let _ = self.status.remove_attribute("role");
        }
        if matches!(state.phase, Phase::Unsupported(_)) && cell.allow_download {
            let hint = element("span", "video-hint");
            hint.set_text_content(Some(tr(
                "La vidéo peut être téléchargée et lue par un autre logiciel.",
            )));
            let _ = self.status.append_child(&hint);
        }
        // Controls.
        for (key, b) in &self.buttons {
            let title = match key {
                VideoKey::First => tr("Première image (Origine)"),
                VideoKey::Previous => tr("Image précédente (←)"),
                VideoKey::Next => tr("Image suivante (→)"),
                VideoKey::Last => tr("Dernière image (Fin)"),
                VideoKey::Fit => tr("Ajuster (R)"),
                _ if state.playing => tr("Pause (Espace)"),
                _ => tr("Lecture (Espace)"),
            };
            attr(b, "title", title);
            attr(b, "aria-label", title);
            if ready {
                let _ = b.remove_attribute("disabled");
            } else {
                attr(b, "disabled", "");
            }
        }
        let (path, filled) = media_path(VideoKey::PlayPause, state.playing);
        self.play.set_inner_html(&svg(path, filled));
        attr(&self.play, "aria-pressed", &state.playing.to_string());
        self.seek.set_disabled(!ready);
        attr(&self.seek, "max", &frames.saturating_sub(1).to_string());
        self.seek
            .set_value(&shown.map_or(0, |(f, _)| f).to_string());
        attr(&self.seek, "title", tr("Position dans la vidéo"));
        attr(&self.seek, "aria-label", tr("Position dans la vidéo"));
        let time = state
            .index
            .as_ref()
            .zip(shown)
            .and_then(|(i, (f, _))| i.frame(f))
            .map_or(0, |u| u.time_us) as f64;
        let duration = state.index.as_ref().map_or(0.0, |i| i.duration_us());
        let image = trf(
            "Image {i} / {n}",
            &[
                (
                    "i",
                    shown.map_or("–".to_owned(), |(f, _)| (f + 1).to_string()),
                ),
                ("n", frames.to_string()),
            ],
        );
        self.position.set_text_content(Some(&format!(
            "{image} · {} / {}",
            crate::i18n::decimal(&format_time(time)),
            crate::i18n::decimal(&format_time(duration))
        )));
        let _ = js_sys::Reflect::set(
            &self.speed,
            &"value".into(),
            &state.speed.to_string().into(),
        );
        // The options in the language of the moment.
        let options = self.speed.children();
        for (i, s) in SPEEDS.iter().enumerate() {
            if let Some(option) = options.item(i as u32) {
                option.set_text_content(Some(&speed_label(*s, crate::i18n::lang())));
            }
        }
        attr(&self.speed, "title", tr("Vitesse de lecture ([ et ])"));
        attr(&self.speed, "aria-label", tr("Vitesse de lecture ([ et ])"));
        toggle_class(&self.looping, "on", state.looping);
        attr(&self.looping, "aria-pressed", &state.looping.to_string());
        attr(&self.looping, "title", tr("Lecture en boucle"));
        attr(&self.looping, "aria-label", tr("Lecture en boucle"));
        // Notes of the index, and the slices the software decoder concealed
        // (G5).
        let mut notes: Vec<(&'static str, String)> = state
            .index
            .iter()
            .flat_map(|i| i.notes.iter())
            .filter_map(note_text)
            .collect();
        let concealed = session.as_ref().map_or(0, VideoBackend::concealed);
        if concealed > 0 {
            notes.push((
                "video-concealed",
                trf(
                    "{n} tranche(s) corrompue(s) masquée(s) en noir",
                    &[("n", concealed.to_string())],
                ),
            ));
        }
        if *self.noted.borrow() != notes {
            self.notes.set_inner_html("");
            for (id, text) in &notes {
                let note = element("span", "video-note");
                attr(&note, "data-testid", id);
                note.set_text_content(Some(text));
                let _ = self.notes.append_child(&note);
            }
            toggle_class(&self.notes, "hidden", notes.is_empty());
            *self.noted.borrow_mut() = notes;
        }
        // Test and debug attributes of the cell.
        let root = &self.root;
        attr(
            root,
            "data-video-frame",
            &shown.map(|(f, _)| f.to_string()).unwrap_or_default(),
        );
        attr(
            root,
            "data-video-frames",
            &state
                .index
                .as_ref()
                .map(|i| i.frames().to_string())
                .unwrap_or_default(),
        );
        attr(root, "data-video-playing", &state.playing.to_string());
        attr(
            root,
            "data-video-codec",
            state.index.as_ref().map_or("", |i| i.codec_string.as_str()),
        );
        attr(root, "data-video-support", state.phase.support());
        attr(
            root,
            "data-video-decoder",
            session.as_ref().map_or("", VideoBackend::kind),
        );
        attr(root, "data-video-dropped", &state.dropped.to_string());
        attr(
            root,
            "data-video-size",
            &shown
                .map(|(_, (w, h))| format!("{w}x{h}"))
                .unwrap_or_default(),
        );
        attr(root, "data-video-speed", &state.speed.to_string());
        attr(root, "data-video-loop", &state.looping.to_string());
        attr(
            root,
            "data-video-instance",
            state.selected.as_deref().unwrap_or_default(),
        );
        if state.debug {
            attr(
                root,
                "data-video-decode-ms",
                &session
                    .as_ref()
                    .and_then(VideoBackend::decode_ms)
                    .map(|ms| format!("{ms:.1}"))
                    .unwrap_or_default(),
            );
            attr(
                root,
                "data-video-decode-mean-ms",
                &session
                    .as_ref()
                    .and_then(VideoBackend::decode_mean_ms)
                    .map(|ms| format!("{ms:.2}"))
                    .unwrap_or_default(),
            );
            attr(root, "data-video-open-frames", &open_frames().to_string());
            attr(
                root,
                "data-video-view",
                &picture
                    .map(|(x, y, w, h)| format!("{x:.2},{y:.2},{w:.2},{h:.2}"))
                    .unwrap_or_default(),
            );
        }
    }

    /// Draws the shown frame at `at` in a canvas of the stage's size.
    fn draw(
        &self,
        at: Option<(f64, f64, f64, f64)>,
        (w, h): (f64, f64),
        session: Option<VideoBackend>,
    ) {
        let dpr = device_pixel_ratio();
        let (cw, ch) = ((w * dpr).round() as u32, (h * dpr).round() as u32);
        if self.canvas.width() != cw || self.canvas.height() != ch {
            self.canvas.set_width(cw);
            self.canvas.set_height(ch);
        }
        let Some(ctx) = context_2d(&self.canvas) else {
            return;
        };
        ctx.set_fill_style_str("#000");
        ctx.fill_rect(0.0, 0.0, f64::from(cw), f64::from(ch));
        if let (Some(at), Some(session)) = (at, session) {
            session.draw(&ctx, at);
        }
    }
}

fn pan_by(cell: Cell, d: (f64, f64)) {
    cell.view.update(|v| {
        v.pan.0 += d.0;
        v.pan.1 += d.1;
    });
}

/// Fingers: one drags, two pinch and pan, a double tap fits.
fn gestures(cell: Cell, gestures: Vec<Gesture>) {
    for gesture in gestures {
        match gesture {
            Gesture::Start { at } => cell.drag.set_value(Some(at)),
            Gesture::Move { at } => {
                if let Some(from) = cell.drag.get_value() {
                    pan_by(cell, (at.0 - from.0, at.1 - from.1));
                    cell.drag.set_value(Some(at));
                }
            }
            Gesture::End { .. } => cell.drag.set_value(None),
            Gesture::Tap { double, .. } => {
                if double {
                    cell.view.set(VideoView::default());
                }
            }
            Gesture::Transform {
                center,
                factor,
                pan,
            } => {
                let canvas = cell.size.get_untracked();
                cell.view
                    .update(|v| *v = zoom_at(v, factor, center, canvas));
                pan_by(cell, pan);
            }
            Gesture::Scroll(_) => {}
        }
    }
}

/// `?debug=1`: `window.oxideviewerVideoOpenFrames()`, the decoded frames
/// not closed yet, every video cell together (0 once none is shown);
/// `window.oxideviewerVideoAbortWorker()`, the MPEG-2 worker opened last
/// dies as on a panic (G4).
fn install_debug_hook() {
    thread_local! {
        static INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if INSTALLED.with(|i| i.replace(true)) {
        return;
    }
    let hook = Closure::<dyn Fn() -> f64>::new(|| open_frames() as f64);
    let _ = js_sys::Reflect::set(
        &js_sys::global(),
        &"oxideviewerVideoOpenFrames".into(),
        hook.as_ref(),
    );
    hook.forget();
    let abort = Closure::<dyn Fn() -> bool>::new(crate::video_soft::abort_last_worker);
    let _ = js_sys::Reflect::set(
        &js_sys::global(),
        &"oxideviewerVideoAbortWorker".into(),
        abort.as_ref(),
    );
    abort.forget();
}

fn context_2d(canvas: &HtmlCanvasElement) -> Option<CanvasRenderingContext2d> {
    canvas.get_context("2d").ok()??.dyn_into().ok()
}

/// Fetches, indexes, checks and opens instance `meta` for load `run`; a
/// result for a load no longer the cell's is dropped (closed).
#[allow(clippy::too_many_arguments)]
async fn load(
    fetch: &VideoFetch,
    meta: InstanceMeta,
    keep: bool,
    run: u64,
    generation: StoredValue<u64>,
    phase: RwSignal<Phase>,
    player: Player,
    stream: StoredValue<Option<SendWrapper<Stream>>>,
) {
    let current = move || generation.try_get_value() == Some(run);
    let mut last_shown = 0u64;
    let progress = move |received: u64, total: Option<u64>| {
        // A few updates per second at most.
        if received >= last_shown + (256 << 10) || total == Some(received) {
            last_shown = received;
            if current() {
                phase.try_set(Phase::Loading { received, total });
            }
        }
    };
    let fetched = fetch_video(fetch, &meta, keep, progress).await;
    if !current() {
        return;
    }
    let (fetched, software) = match fetched {
        Ok(f) => f,
        Err(e) => {
            phase.try_set(Phase::Failed(e));
            return;
        }
    };
    let video = match fetched.video {
        Ok(v) => Rc::new(v),
        Err(e) => {
            if let Some(raw) = fetched.download {
                stream.try_set_value(Some(SendWrapper::new(Stream {
                    data: Rc::new(Video {
                        data: Vec::new(),
                        index: empty_index(),
                    }),
                    raw: Some(raw),
                })));
            }
            phase.try_set(Phase::Failed(trf("Vidéo illisible : {e}", &[("e", e)])));
            return;
        }
    };
    if keep {
        stream.try_set_value(Some(SendWrapper::new(Stream {
            data: video.clone(),
            raw: fetched.download,
        })));
    }
    let index = Arc::new(video.index.clone());
    let version = player.version;
    let on_change = move || {
        version.try_update(|v| *v += 1);
    };
    // MPEG-2: the worker that indexed it decodes it; else WebCodecs, when
    // the browser says it decodes it.
    let session = match software {
        SoftwareDecoder::Ready(worker) => {
            player.index.try_set(Some(index.clone()));
            VideoBackend::Software(SoftSession::open(video, worker, on_change))
        }
        SoftwareDecoder::Refused(why) => {
            player.index.try_set(Some(index.clone()));
            phase.try_set(Phase::Unsupported(trf(
                "Vidéo MPEG-2 non lue : {e}",
                &[("e", why)],
            )));
            return;
        }
        SoftwareDecoder::None => {
            let supported = check_support(&video.index).await;
            if !current() {
                return;
            }
            player.index.try_set(Some(index.clone()));
            if let Err(why) = supported {
                phase.try_set(Phase::Unsupported(why));
                return;
            }
            VideoBackend::WebCodecs(VideoSession::open(video, on_change))
        }
    };
    let last = index
        .presentation
        .last()
        .and_then(|&d| index.units.get(d as usize))
        .map_or(0.0, |u| u.time_us as f64);
    player
        .clock
        .try_set_value(PlaybackClock::new(index.duration_us(), last));
    player
        .session
        .try_set_value(Some(SendWrapper::new(session.clone())));
    phase.try_set(Phase::Ready);
    session.seek(0, now_ms());
    player.ensure_running();
}

/// An index of nothing, for a stream kept only to be downloaded.
fn empty_index() -> VideoIndex {
    VideoIndex {
        container: Container::AnnexB,
        codec: oxideviewer_core::video::VideoCodec::H264,
        codec_string: String::new(),
        profile: 0,
        level: 0,
        coded: (0, 0),
        visible: (0, 0),
        sample_aspect: None,
        bit_depth: 8,
        chroma_format: 1,
        color: Default::default(),
        description: None,
        units: Vec::new(),
        presentation: Vec::new(),
        frame_duration_us: 40_000.0,
        timing: oxideviewer_core::video::TimingSource::Default,
        reorder_depth: 0,
        parameter_sets: Vec::new(),
        notes: Vec::new(),
    }
}

/// Saves the stream on the user's computer, as received.
fn download_stream(
    stream: StoredValue<Option<SendWrapper<Stream>>>,
    description: &str,
    selected: Option<String>,
    instances: Signal<Vec<Arc<InstanceMeta>>>,
) {
    let several = instances.with_untracked(|l| l.len() > 1);
    let number = selected.and_then(|sop| {
        instances.with_untracked(|l| {
            l.iter()
                .find(|m| m.sop_instance_uid == sop)
                .and_then(|m| m.instance_number)
        })
    });
    let file = stream.with_value(|s| {
        let s = s.as_ref()?;
        let (data, container, codec) = match &s.raw {
            Some((raw, container)) => (raw.clone(), *container, s.data.index.codec),
            None => (
                s.data.data.clone(),
                Some(s.data.index.container),
                s.data.index.codec,
            ),
        };
        let instance = several.then_some(number).flatten();
        let (name, mime) = match container {
            Some(c) => (
                download_name(description, instance, c, codec),
                download_mime(c, codec),
            ),
            None => (
                format!("{}.bin", crate::download::file_stem(description, "video")),
                "application/octet-stream",
            ),
        };
        Some(DownloadFile { name, mime, data })
    });
    if let Some(file) = file {
        leptos::task::spawn_local(async move {
            if let Err(e) = save(vec![file]).await {
                leptos::logging::warn!("vidéo non enregistrée : {e}");
            }
        });
    }
}
