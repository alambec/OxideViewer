//! Pure parts of the video cell (BF-13, EF-13.1), tested natively: the
//! `video:<series>` pseudo-UID of the videos a mixed series sets apart, the
//! playback clock (speed, loop, frames skipped when late), the bounded
//! reserve of decoded frames that closes what it lets go, the keys of a
//! video cell, the fit / zoom / pan of the picture, the retrieval order of
//! a stream and the texts of its bar, and [`SoftPlayer`], the page's side
//! of the software MPEG-2 decoder. WebCodecs is driven by
//! `video_codec::VideoSession`, the software decoder by
//! `video_soft::SoftSession`, the cell drawn by
//! `components::video_viewport`.

use oxideviewer_core::json::DicomJson;
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::video::{Container, VideoCodec};

use dicom_dictionary_std::tags;

/// Prefix of the pseudo-UID of a cell showing the videos of a series apart
/// from its stack (a mixed series: photographs and a video).
pub const VIDEO_PREFIX: &str = "video:";

/// Decoded frames kept ahead of (or just behind) the one shown, at most.
pub const RESERVE_FRAMES: usize = 8;

/// Chunks waiting in the decoder at most while playing (`decodeQueueSize`).
pub const MAX_DECODE_QUEUE: u32 = 8;

/// Zoom of the picture, from the fitted size.
pub const MIN_ZOOM: f64 = 1.0;
pub const MAX_ZOOM: f64 = 8.0;

/// Playback speeds offered, slowest first (`[` / `]`, `video-speed`).
pub const SPEEDS: [f64; 6] = [0.25, 0.5, 1.0, 1.5, 2.0, 4.0];

/// Pseudo-UID of the video cell of `series`.
pub fn video_uid(series: &str) -> String {
    format!("{VIDEO_PREFIX}{series}")
}

/// Series whose videos the cell `uid` shows; `None` for any other UID.
pub fn video_base(uid: &str) -> Option<&str> {
    uid.strip_prefix(VIDEO_PREFIX).filter(|s| !s.is_empty())
}

/// Something that holds decoder memory until it is closed (a WebCodecs
/// `VideoFrame`).
pub trait Closable {
    fn close(self);
}

/// Decoded frames kept for later, by frame number (presentation rank): at
/// most `capacity`; whatever it lets go — a frame over the capacity, a
/// duplicate, the rest when cleared or dropped — is closed.
pub struct FrameReserve<T: Closable> {
    capacity: usize,
    items: Vec<(usize, T)>,
}

impl<T: Closable> FrameReserve<T> {
    pub fn new(capacity: usize) -> Self {
        FrameReserve {
            capacity,
            items: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn contains(&self, frame: usize) -> bool {
        self.items.iter().any(|(f, _)| *f == frame)
    }

    /// Frames held, in no particular order.
    pub fn frames(&self) -> impl Iterator<Item = usize> + '_ {
        self.items.iter().map(|(f, _)| *f)
    }

    /// How far `frame` is from `target` for keeping: the frames after it
    /// first (a play goes forwards), those before it four times as far.
    fn distance(frame: usize, target: usize) -> usize {
        if frame >= target {
            frame - target
        } else {
            (target - frame).saturating_mul(4)
        }
    }

    /// Keeps `item` as frame `frame`, the frame wanted next being `target`:
    /// beyond the capacity, the frame farthest from `target` is closed (it
    /// may be this one). Returns whether `item` was kept.
    pub fn insert(&mut self, frame: usize, item: T, target: usize) -> bool {
        if self.capacity == 0 || self.contains(frame) {
            item.close();
            return false;
        }
        self.items.push((frame, item));
        let mut kept = true;
        while self.items.len() > self.capacity {
            let farthest = self
                .items
                .iter()
                .enumerate()
                .max_by_key(|(k, (f, _))| (Self::distance(*f, target), *k))
                .map(|(k, _)| k)
                .unwrap_or(0);
            let (f, dropped) = self.items.swap_remove(farthest);
            kept &= f != frame;
            dropped.close();
        }
        kept
    }

    /// Takes frame `frame` out (to be shown).
    pub fn take(&mut self, frame: usize) -> Option<T> {
        let at = self.items.iter().position(|(f, _)| *f == frame)?;
        Some(self.items.swap_remove(at).1)
    }

    /// Closes the frames for which `drop` is true.
    pub fn close_where(&mut self, drop: impl Fn(usize) -> bool) {
        let mut k = 0;
        while k < self.items.len() {
            if drop(self.items[k].0) {
                self.items.swap_remove(k).1.close();
            } else {
                k += 1;
            }
        }
    }

    /// Closes every frame.
    pub fn clear(&mut self) {
        for (_, item) in self.items.drain(..) {
            item.close();
        }
    }
}

impl<T: Closable> Drop for FrameReserve<T> {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Where a play is: wall clock (ms, `performance.now()`) to media time
/// (µs from the first frame), at a speed, looping or not. Pure: the cell
/// asks it the time at each animation frame, and shows the frame of that
/// time when it is decoded (never waits for the decoder).
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackClock {
    playing: bool,
    speed: f64,
    looping: bool,
    /// Wall time and media time of the last change.
    anchor_ms: f64,
    anchor_us: f64,
    /// Length of the video (the last frame's time plus a frame), µs.
    duration_us: f64,
    /// Time of the last frame, µs: where a play that ends stops.
    last_us: f64,
    /// Loops done since the anchor, at the last tick.
    loops: i64,
}

/// What the clock says at an animation frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tick {
    /// Media time, µs.
    pub position_us: f64,
    /// The play reached the end and stopped (no loop).
    pub ended: bool,
    /// The play went back to the start (loop) since the last tick.
    pub wrapped: bool,
}

impl PlaybackClock {
    /// A paused clock at the start of a video of `duration_us`, whose last
    /// frame is at `last_us`.
    pub fn new(duration_us: f64, last_us: f64) -> Self {
        PlaybackClock {
            playing: false,
            speed: 1.0,
            looping: false,
            anchor_ms: 0.0,
            anchor_us: 0.0,
            duration_us: duration_us.max(1.0),
            last_us: last_us.clamp(0.0, duration_us.max(1.0)),
            loops: 0,
        }
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn looping(&self) -> bool {
        self.looping
    }

    /// Media time since the anchor without wrap nor clamp.
    fn raw_us(&self, now_ms: f64) -> f64 {
        if self.playing {
            self.anchor_us + (now_ms - self.anchor_ms).max(0.0) * 1000.0 * self.speed
        } else {
            self.anchor_us
        }
    }

    /// Media time at `now_ms`.
    pub fn position_us(&self, now_ms: f64) -> f64 {
        let raw = self.raw_us(now_ms);
        if self.looping && self.playing {
            raw.rem_euclid(self.duration_us)
        } else {
            raw.clamp(0.0, self.last_us)
        }
    }

    fn anchor(&mut self, now_ms: f64, at_us: f64) {
        self.anchor_ms = now_ms;
        self.anchor_us = at_us;
        self.loops = 0;
    }

    /// Starts playing from where it is (from the start when it stood on the
    /// last frame without loop).
    pub fn play(&mut self, now_ms: f64) {
        if self.playing {
            return;
        }
        let at = self.anchor_us;
        let at = if !self.looping && at >= self.last_us {
            0.0
        } else {
            at
        };
        self.playing = true;
        self.anchor(now_ms, at);
    }

    pub fn pause(&mut self, now_ms: f64) {
        if !self.playing {
            return;
        }
        let at = self.position_us(now_ms);
        self.playing = false;
        self.anchor(now_ms, at);
    }

    /// Goes to media time `at_us`, playing on if it was.
    pub fn seek(&mut self, at_us: f64, now_ms: f64) {
        self.anchor(now_ms, at_us.clamp(0.0, self.last_us));
    }

    pub fn set_speed(&mut self, speed: f64, now_ms: f64) {
        let at = self.position_us(now_ms);
        self.speed = speed.clamp(SPEEDS[0], SPEEDS[SPEEDS.len() - 1]);
        self.anchor(now_ms, at);
    }

    pub fn set_looping(&mut self, looping: bool, now_ms: f64) {
        let at = self.position_us(now_ms);
        self.looping = looping;
        self.anchor(now_ms, at);
    }

    /// The time to show at `now_ms`: a play without loop that passes the
    /// last frame stops on it.
    pub fn tick(&mut self, now_ms: f64) -> Tick {
        let raw = self.raw_us(now_ms);
        if !self.playing {
            return Tick {
                position_us: self.position_us(now_ms),
                ended: false,
                wrapped: false,
            };
        }
        if self.looping {
            let loops = raw.div_euclid(self.duration_us) as i64;
            let wrapped = loops != self.loops;
            self.loops = loops;
            return Tick {
                position_us: raw.rem_euclid(self.duration_us),
                ended: false,
                wrapped,
            };
        }
        if raw >= self.duration_us {
            self.playing = false;
            let last = self.last_us;
            self.anchor(now_ms, last);
            return Tick {
                position_us: last,
                ended: true,
                wrapped: false,
            };
        }
        Tick {
            position_us: raw.clamp(0.0, self.last_us),
            ended: false,
            wrapped: false,
        }
    }
}

/// What to show at an animation frame of a play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameStep {
    /// The frame to show now, if a newer one than the last shown is ready.
    pub show: Option<usize>,
    /// Frames between the last shown and that one that are never shown.
    pub dropped: u32,
}

/// The frame to show when the clock says `due`, the last shown being
/// `last` (`None` after a seek or a loop): the latest decoded frame
/// (`ready`) after `last` and not after `due`. A late decoder shows the
/// newest it has: the frames passed over are dropped.
pub fn next_frame(due: usize, last: Option<usize>, ready: impl Fn(usize) -> bool) -> FrameStep {
    let from = last.map_or(0, |l| l + 1);
    if due < from {
        return FrameStep {
            show: None,
            dropped: 0,
        };
    }
    match (from..=due).rev().find(|&f| ready(f)) {
        Some(f) => FrameStep {
            show: Some(f),
            dropped: (f - from) as u32,
        },
        None => FrameStep {
            show: None,
            dropped: 0,
        },
    }
}

/// Requests for frames not wanted yet (read ahead while playing) waiting
/// for the software decoder at most: the worker answers one at a time, so
/// a seek waits for these before its own.
pub const MAX_AHEAD_REQUESTS: usize = 2;

/// What a call of [`SoftPlayer`] asks of the page: frames to request of
/// the worker, in order, and whether the shown frame changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SoftStep {
    pub requests: Vec<usize>,
    pub changed: bool,
}

/// The page's side of a software decoder that answers one frame request
/// at a time (MPEG-2 in a worker, BF-13 task 7), with the contract of the
/// WebCodecs session: a frame by presentation rank, a reserve of
/// [`RESERVE_FRAMES`] decoded frames at most (closed as they are let go),
/// a play that shows the newest frame ready when the clock says (the
/// others dropped), read ahead by [`MAX_AHEAD_REQUESTS`] requests at most,
/// everything closed by [`SoftPlayer::close`]. Pure: the page posts the
/// requests and hands back the answers.
pub struct SoftPlayer<T: Closable> {
    frames: usize,
    reserve: FrameReserve<T>,
    shown: Option<(usize, T)>,
    /// The frame asked for (a seek) and not shown yet.
    target: Option<usize>,
    /// Frames requested and not answered, in the order asked.
    in_flight: Vec<usize>,
    /// While playing: the frame due and the last one read ahead.
    ahead: Option<(usize, usize)>,
    /// The worker is gone ([`SoftPlayer::fail`]): nothing is asked any more.
    failed: bool,
    closed: bool,
}

impl<T: Closable> SoftPlayer<T> {
    /// A player of a video of `frames` frames.
    pub fn new(frames: usize) -> Self {
        SoftPlayer {
            frames,
            reserve: FrameReserve::new(RESERVE_FRAMES),
            shown: None,
            target: None,
            in_flight: Vec::new(),
            ahead: None,
            failed: false,
            closed: false,
        }
    }

    /// The frame shown.
    pub fn shown(&self) -> Option<usize> {
        self.shown.as_ref().map(|(f, _)| *f)
    }

    /// The frame shown and what shows it.
    pub fn shown_item(&self) -> Option<&T> {
        self.shown.as_ref().map(|(_, item)| item)
    }

    /// The frame asked for and not shown yet.
    pub fn pending(&self) -> Option<usize> {
        self.target
    }

    /// Frames waiting in the reserve.
    pub fn reserved(&self) -> usize {
        self.reserve.len()
    }

    /// Requests not answered yet.
    pub fn in_flight(&self) -> &[usize] {
        &self.in_flight
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    fn ready(&self, frame: usize) -> bool {
        self.shown() == Some(frame) || self.reserve.contains(frame)
    }

    fn show(&mut self, frame: usize, item: T) {
        if let Some((_, old)) = self.shown.replace((frame, item)) {
            old.close();
        }
        if self.target == Some(frame) {
            self.target = None;
        }
    }

    fn request(&mut self, frame: usize, step: &mut SoftStep) {
        self.in_flight.push(frame);
        step.requests.push(frame);
    }

    /// Read ahead from the due frame: the first frames up to `until` that
    /// are neither shown, kept nor asked, while the requests ahead and the
    /// reserve have room.
    fn refill(&mut self, step: &mut SoftStep) {
        let Some((due, until)) = self.ahead else {
            return;
        };
        let last = until.min(self.frames.saturating_sub(1));
        for f in due..=last {
            let room = self.in_flight.len() < MAX_AHEAD_REQUESTS
                && self.reserve.len() + self.in_flight.len() < RESERVE_FRAMES;
            if !room {
                break;
            }
            if !self.ready(f) && !self.in_flight.contains(&f) {
                self.request(f, step);
            }
        }
    }

    /// Shows frame `frame` (presentation rank): at once when it is shown or
    /// kept, else once the worker answers the request returned.
    pub fn seek(&mut self, frame: usize) -> SoftStep {
        let mut step = SoftStep::default();
        if self.closed || self.failed || self.frames == 0 {
            return step;
        }
        let frame = frame.min(self.frames - 1);
        self.ahead = None;
        if self.shown() == Some(frame) {
            self.target = None;
            return step;
        }
        if let Some(item) = self.reserve.take(frame) {
            self.show(frame, item);
            step.changed = true;
            return step;
        }
        self.target = Some(frame);
        if !self.in_flight.contains(&frame) {
            self.request(frame, &mut step);
        }
        step
    }

    /// While playing: shows the newest frame ready up to `due` after the
    /// last shown (`last`, `None` after a seek or a loop), and reads ahead
    /// of `due`.
    pub fn play_to(&mut self, due: usize, last: Option<usize>) -> (FrameStep, SoftStep) {
        let mut step = SoftStep::default();
        if self.closed || self.failed || self.frames == 0 {
            let none = FrameStep {
                show: None,
                dropped: 0,
            };
            return (none, step);
        }
        let due = due.min(self.frames - 1);
        let frame = next_frame(due, last, |f| self.ready(f));
        if let Some(f) = frame.show {
            if let Some(item) = self.reserve.take(f) {
                self.show(f, item);
                step.changed = true;
            }
            // Older frames will not be shown any more.
            self.reserve.close_where(|g| g < f);
        }
        self.target = None;
        self.ahead = Some((due, due + RESERVE_FRAMES));
        self.refill(&mut step);
        (frame, step)
    }

    /// The worker's answer for frame `frame`: its picture, or `None` when it
    /// could not be decoded (then no longer awaited). Shown when it is the
    /// one asked for, else kept (or closed when shown already).
    pub fn answer(&mut self, frame: usize, item: Option<T>) -> SoftStep {
        let mut step = SoftStep::default();
        if let Some(k) = self.in_flight.iter().position(|&f| f == frame) {
            self.in_flight.remove(k);
        }
        let Some(item) = item else {
            if self.target == Some(frame) {
                self.target = None;
            }
            return step;
        };
        if self.closed {
            item.close();
            return step;
        }
        if self.target == Some(frame) {
            self.show(frame, item);
            step.changed = true;
        } else if self.shown() == Some(frame) {
            item.close();
        } else {
            let around = self.target.or(self.shown()).unwrap_or(0);
            self.reserve.insert(frame, item, around);
        }
        self.refill(&mut step);
        step
    }

    /// The worker is gone: nothing more will come nor be asked, the frame
    /// shown stays.
    pub fn fail(&mut self) {
        self.failed = true;
        self.in_flight.clear();
        self.target = None;
        self.ahead = None;
        self.reserve.clear();
    }

    /// Closes every frame; the player does nothing after.
    pub fn close(&mut self) {
        self.closed = true;
        self.fail();
        if let Some((_, item)) = self.shown.take() {
            item.close();
        }
    }
}

impl<T: Closable> Drop for SoftPlayer<T> {
    fn drop(&mut self) {
        self.close();
    }
}

/// The next speed up (`faster`) or down from `speed`.
pub fn step_speed(speed: f64, faster: bool) -> f64 {
    if faster {
        SPEEDS
            .iter()
            .copied()
            .find(|s| *s > speed + 1e-9)
            .unwrap_or(SPEEDS[SPEEDS.len() - 1])
    } else {
        SPEEDS
            .iter()
            .rev()
            .copied()
            .find(|s| *s < speed - 1e-9)
            .unwrap_or(SPEEDS[0])
    }
}

/// `×0.25` … `×4`, with the decimal separator of `lang` (`×0,25` in
/// French, German and Italian).
pub fn speed_label(speed: f64, lang: crate::i18n::Lang) -> String {
    let text = if (speed - speed.round()).abs() < 1e-9 {
        format!("{speed:.0}")
    } else if (speed * 10.0 - (speed * 10.0).round()).abs() < 1e-9 {
        format!("{speed:.1}")
    } else {
        format!("{speed:.2}")
    };
    format!("×{}", crate::i18n::decimal_in(&text, lang))
}

/// A key of the active video cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoKey {
    PlayPause,
    Previous,
    Next,
    First,
    Last,
    Slower,
    Faster,
    /// Fits the picture again (`R`).
    Fit,
}

impl VideoKey {
    const ALL: [VideoKey; 8] = [
        VideoKey::PlayPause,
        VideoKey::Previous,
        VideoKey::Next,
        VideoKey::First,
        VideoKey::Last,
        VideoKey::Slower,
        VideoKey::Faster,
        VideoKey::Fit,
    ];

    /// Its number between the page's two modules (the video cell is in the
    /// media cells' module, `media_cell`).
    pub fn code(self) -> u32 {
        Self::ALL.iter().position(|k| *k == self).unwrap_or(0) as u32
    }

    pub fn from_code(code: u32) -> Option<VideoKey> {
        Self::ALL.get(code as usize).copied()
    }
}

/// What `key` does in a video cell (Space, ← → ↑ ↓, Home, End, `[`, `]`,
/// `R`); `None`: not a video key.
pub fn video_key(key: &str) -> Option<VideoKey> {
    Some(match key {
        " " => VideoKey::PlayPause,
        "ArrowLeft" | "ArrowUp" => VideoKey::Previous,
        "ArrowRight" | "ArrowDown" => VideoKey::Next,
        "Home" => VideoKey::First,
        "End" => VideoKey::Last,
        "[" => VideoKey::Slower,
        "]" => VideoKey::Faster,
        "r" | "R" => VideoKey::Fit,
        _ => return None,
    })
}

/// Zoom and pan of the picture in its cell: the fitted picture scaled by
/// `zoom` (1 to 8) about the cell's centre, then moved by `pan` (CSS px).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoView {
    pub zoom: f64,
    pub pan: (f64, f64),
}

impl Default for VideoView {
    fn default() -> Self {
        VideoView {
            zoom: 1.0,
            pan: (0.0, 0.0),
        }
    }
}

/// Where the picture of `frame` (display size) goes in a canvas of
/// `canvas` (both in the same unit): x, y, width, height.
pub fn placement(view: &VideoView, canvas: (f64, f64), frame: (f64, f64)) -> (f64, f64, f64, f64) {
    if frame.0 <= 0.0 || frame.1 <= 0.0 || canvas.0 <= 0.0 || canvas.1 <= 0.0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let fit = (canvas.0 / frame.0).min(canvas.1 / frame.1);
    let (w, h) = (frame.0 * fit * view.zoom, frame.1 * fit * view.zoom);
    (
        (canvas.0 - w) / 2.0 + view.pan.0,
        (canvas.1 - h) / 2.0 + view.pan.1,
        w,
        h,
    )
}

/// `view` zoomed by `factor` about point `at` of the canvas (which stays
/// on the same point of the picture), the zoom kept within 1 to 8; back at
/// 1, the picture is centred again.
pub fn zoom_at(view: &VideoView, factor: f64, at: (f64, f64), canvas: (f64, f64)) -> VideoView {
    if !factor.is_finite() || factor <= 0.0 {
        return *view;
    }
    let zoom = (view.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    if (zoom - MIN_ZOOM).abs() < 1e-9 {
        return VideoView::default();
    }
    let k = zoom / view.zoom;
    let centre = (canvas.0 / 2.0, canvas.1 / 2.0);
    let pan = (
        at.0 - centre.0 - (at.0 - centre.0 - view.pan.0) * k,
        at.1 - centre.1 - (at.1 - centre.1 - view.pan.1) * k,
    );
    VideoView { zoom, pan }
}

/// `mm:ss.cc` (`h:mm:ss.cc` from an hour) of `us` µs.
pub fn format_time(us: f64) -> String {
    let cs = (us.max(0.0) / 10_000.0).floor() as u64;
    let (h, m, s, c) = (cs / 360_000, cs / 6000 % 60, cs / 100 % 60, cs % 100);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{c:02}")
    } else {
        format!("{m:02}:{s:02}.{c:02}")
    }
}

/// Length of a video in seconds as its attributes say it, for the card's
/// thumbnail before anything is downloaded: Number of Frames times Frame
/// Time, else over Cine Rate; `None` when they do not say.
pub fn duration_hint(meta: &InstanceMeta) -> Option<f64> {
    duration_hint_json(&meta.raw)
}

fn duration_hint_json(ds: &DicomJson) -> Option<f64> {
    let frames = f64::from(ds.u32(tags::NUMBER_OF_FRAMES).filter(|n| *n > 0)?);
    let plausible = |v: &f64| v.is_finite() && *v > 0.0;
    if let Some(ms) = ds.f64(tags::FRAME_TIME).filter(plausible) {
        return Some(frames * ms / 1000.0);
    }
    ds.f64(tags::CINE_RATE)
        .filter(plausible)
        .map(|rate| frames / rate)
}

/// `m:ss` of a length in seconds, as the thumbnail says it.
pub fn short_duration(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// How the stream of an instance is fetched, in order (BF-13 task 0): the
/// bulk data of Pixel Data when the metadata give its URI (every part, as
/// Orthanc sends one per fragment), the Part 10 instance, then frame 1 in
/// its stored syntax, asked once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retrieval {
    BulkData(String),
    Part10,
    Frame,
}

/// The retrieval steps of instance `meta`.
pub fn retrieval_steps(meta: &InstanceMeta) -> Vec<Retrieval> {
    let mut steps = Vec::with_capacity(3);
    if let Some(uri) = meta.raw.bulk_data_uri(tags::PIXEL_DATA) {
        steps.push(Retrieval::BulkData(uri.to_owned()));
    }
    steps.push(Retrieval::Part10);
    steps.push(Retrieval::Frame);
    steps
}

/// MIME type of a downloaded stream.
pub fn download_mime(container: Container, codec: VideoCodec) -> &'static str {
    match (container, codec) {
        (Container::Mp4, _) => "video/mp4",
        (Container::MpegTs, _) => "video/mp2t",
        (Container::MpegPs | Container::Mpeg2Es, _) => "video/mpeg",
        (Container::AnnexB, VideoCodec::Hevc) => "video/h265",
        (Container::AnnexB, _) => "video/h264",
    }
}

/// File name of a downloaded stream: the series description (or `video`),
/// the instance number when the series has several, the container's
/// extension.
pub fn download_name(
    description: &str,
    instance: Option<i32>,
    container: Container,
    codec: VideoCodec,
) -> String {
    let stem = crate::download::file_stem(description, "video");
    let extension = container.extension(codec);
    match instance {
        Some(n) => format!("{stem}_{n}.{extension}"),
        None => format!("{stem}.{extension}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn video_pseudo_uid_round_trips() {
        let uid = video_uid("1.2.3");
        assert_eq!(uid, "video:1.2.3");
        assert_eq!(video_base(&uid), Some("1.2.3"));
        assert_eq!(video_base("1.2.3"), None);
        assert_eq!(video_base("video:"), None);
        assert_eq!(video_base("vrt:1.2.3"), None);
        // Never taken for another pseudo-UID.
        assert_eq!(crate::vrt::vrt_base(&uid), None);
    }

    /// A frame that counts its closes.
    struct Counted(Rc<Cell<usize>>);

    impl Closable for Counted {
        fn close(self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn reserve_is_bounded_and_closes_what_it_drops() {
        let closed = Rc::new(Cell::new(0));
        let item = || Counted(closed.clone());
        let mut reserve = FrameReserve::new(3);
        // Frames 10 to 13 decoded while 10 is wanted: the farthest goes.
        for f in 10..14 {
            reserve.insert(f, item(), 10);
        }
        assert_eq!(reserve.len(), 3);
        assert_eq!(closed.get(), 1);
        assert!(!reserve.contains(13));
        // A frame behind the target counts four times as far.
        assert!(!reserve.insert(8, item(), 10));
        assert_eq!(closed.get(), 2);
        // A duplicate is closed at once.
        assert!(!reserve.insert(11, item(), 10));
        assert_eq!(closed.get(), 3);
        // Taken out: no longer the reserve's to close.
        let shown = reserve.take(10).unwrap();
        assert_eq!(reserve.len(), 2);
        reserve.close_where(|f| f < 12);
        assert_eq!(closed.get(), 4);
        assert_eq!(reserve.frames().collect::<Vec<_>>(), [12]);
        reserve.clear();
        assert_eq!(closed.get(), 5);
        assert!(reserve.is_empty());
        shown.close();
        assert_eq!(closed.get(), 6);
        // Dropped with frames in it: every one closed.
        {
            let mut r = FrameReserve::new(RESERVE_FRAMES);
            for f in 0..20 {
                r.insert(f, item(), 0);
            }
            assert_eq!(r.len(), RESERVE_FRAMES);
        }
        assert_eq!(closed.get(), 6 + 20);
        // No room at all: closed.
        let mut none = FrameReserve::new(0);
        assert!(!none.insert(0, item(), 0));
        assert_eq!(closed.get(), 27);
    }

    /// A frame of a [`SoftPlayer`] test: its number, its closes counted.
    struct Pic(usize, Rc<Cell<usize>>);

    impl Closable for Pic {
        fn close(self) {
            self.1.set(self.1.get() + 1);
        }
    }

    #[test]
    fn soft_player_seeks_reads_ahead_and_closes() {
        let closed = Rc::new(Cell::new(0));
        let pic = |f: usize| Some(Pic(f, closed.clone()));
        let mut p = SoftPlayer::new(48);
        // A seek asks its frame once, shows it when answered.
        let s = p.seek(0);
        assert_eq!(s.requests, [0]);
        assert_eq!(p.pending(), Some(0));
        assert!(p.seek(0).requests.is_empty());
        let s = p.answer(0, pic(0));
        assert!(s.changed && s.requests.is_empty());
        assert_eq!((p.shown(), p.pending()), (Some(0), None));
        assert_eq!(p.shown_item().map(|i| i.0), Some(0));
        // Stepping on: the old frame closed when replaced.
        p.seek(1);
        p.answer(1, pic(1));
        assert_eq!((p.shown(), closed.get()), (Some(1), 1));
        // An answer that is not awaited goes to the reserve, then shows at
        // once when sought.
        p.seek(5);
        p.answer(3, pic(3));
        assert_eq!(p.reserved(), 1);
        p.answer(5, pic(5));
        let s = p.seek(3);
        assert!(s.changed && s.requests.is_empty());
        assert_eq!(p.shown(), Some(3));
        // An undecodable frame is no longer awaited.
        p.seek(40);
        p.answer(40, None);
        assert_eq!((p.pending(), p.shown()), (None, Some(3)));
        // Playing reads ahead, two requests at a time.
        let (step, s) = p.play_to(4, None);
        assert_eq!(step.show, Some(3));
        assert_eq!(s.requests, [4, 5]);
        // Each answer asks the next while the reserve has room.
        let s = p.answer(4, pic(4));
        assert_eq!(s.requests, [6]);
        let (step, _) = p.play_to(6, Some(3));
        assert_eq!(step.show, Some(4));
        // The worker is late: the newest ready frame shows, the others are
        // dropped.
        for f in [5, 6] {
            p.answer(f, pic(f));
        }
        let (step, _) = p.play_to(7, Some(4));
        assert_eq!(
            step,
            FrameStep {
                show: Some(6),
                dropped: 1
            }
        );
        assert!(p.in_flight().len() <= MAX_AHEAD_REQUESTS);
        // The reserve never holds more than its capacity.
        for f in 7..30 {
            p.answer(f, pic(f));
            assert!(p.reserved() <= RESERVE_FRAMES);
        }
        // The worker gone: the frame shown stays, nothing more is asked.
        let mut gone = SoftPlayer::new(10);
        gone.seek(1);
        gone.answer(1, Some(Pic(1, Rc::new(Cell::new(0)))));
        gone.seek(4);
        gone.fail();
        assert_eq!((gone.shown(), gone.pending()), (Some(1), None));
        assert!(gone.seek(5).requests.is_empty());
        assert!(gone.play_to(6, Some(1)).1.requests.is_empty());
        // Closed: every frame it held is closed, later answers too.
        let held = 1 + p.reserved();
        let before = closed.get();
        p.close();
        assert_eq!(closed.get(), before + held);
        assert!(p.seek(2).requests.is_empty());
        p.answer(8, pic(8));
        assert_eq!(closed.get(), before + held + 1);
        // Dropped with frames in it: closed too.
        let closed2 = Rc::new(Cell::new(0));
        {
            let mut q = SoftPlayer::new(10);
            q.seek(2);
            q.answer(2, Some(Pic(2, closed2.clone())));
            q.answer(3, Some(Pic(3, closed2.clone())));
        }
        assert_eq!(closed2.get(), 2);
    }

    #[test]
    fn playback_clock_drops_late_frames() {
        // 48 frames of 40 ms: 1.92 s, the last frame at 1.88 s.
        let (duration, last) = (1_920_000.0, 1_880_000.0);
        let mut clock = PlaybackClock::new(duration, last);
        assert!(!clock.playing());
        assert_eq!(clock.tick(1000.0).position_us, 0.0);
        clock.play(1000.0);
        assert_eq!(clock.tick(1100.0).position_us, 100_000.0);
        // Twice as fast from there.
        clock.set_speed(2.0, 1100.0);
        assert_eq!(clock.tick(1200.0).position_us, 300_000.0);
        clock.pause(1200.0);
        assert_eq!(clock.tick(5000.0).position_us, 300_000.0);
        // Speeds stay within the offered ones.
        clock.set_speed(10.0, 5000.0);
        assert_eq!(clock.speed(), 4.0);
        clock.set_speed(1.0, 5000.0);
        // Played to the end without loop: stops on the last frame.
        clock.play(5000.0);
        let end = clock.tick(7000.0);
        assert!(end.ended);
        assert_eq!(end.position_us, last);
        assert!(!clock.playing());
        // Played again from the last frame: from the start.
        clock.play(8000.0);
        assert_eq!(clock.tick(8040.0).position_us, 40_000.0);
        // Looping: back to the start, said once.
        clock.set_looping(true, 8040.0);
        let t = clock.tick(8040.0 + 1900.0);
        assert!(t.wrapped && !t.ended);
        assert!((t.position_us - 20_000.0).abs() < 1e-6);
        assert!(!clock.tick(8040.0 + 1910.0).wrapped);
        // A seek while playing plays on from there.
        clock.seek(1_000_000.0, 10_000.0);
        assert_eq!(clock.tick(10_040.0).position_us, 1_040_000.0);
        assert!(clock.playing());

        // Frames to show: the newest decoded one up to the due frame, the
        // ones passed over dropped.
        let ready = |f: usize| f != 6 && f != 7;
        assert_eq!(
            next_frame(5, Some(4), ready),
            FrameStep {
                show: Some(5),
                dropped: 0
            }
        );
        assert_eq!(
            next_frame(9, Some(5), ready),
            FrameStep {
                show: Some(9),
                dropped: 3
            }
        );
        // Due frame not decoded yet: the last one before it that is.
        assert_eq!(
            next_frame(7, Some(4), ready),
            FrameStep {
                show: Some(5),
                dropped: 0
            }
        );
        // Nothing newer: nothing to show.
        assert_eq!(next_frame(7, Some(5), ready).show, None);
        assert_eq!(next_frame(3, Some(5), ready).show, None);
        // After a seek or a loop, from the start.
        assert_eq!(next_frame(0, None, ready).show, Some(0));
    }

    #[test]
    fn speeds_step_and_read() {
        assert_eq!(step_speed(1.0, true), 1.5);
        assert_eq!(step_speed(1.0, false), 0.5);
        assert_eq!(step_speed(4.0, true), 4.0);
        assert_eq!(step_speed(0.25, false), 0.25);
        assert_eq!(step_speed(3.0, false), 2.0);
        use crate::i18n::Lang;
        assert_eq!(speed_label(0.25, Lang::Fr), "×0,25");
        assert_eq!(speed_label(1.5, Lang::Fr), "×1,5");
        assert_eq!(speed_label(1.5, Lang::De), "×1,5");
        assert_eq!(speed_label(1.5, Lang::En), "×1.5");
        assert_eq!(speed_label(0.25, Lang::En), "×0.25");
        assert_eq!(speed_label(4.0, Lang::En), "×4");
    }

    #[test]
    fn keys_of_a_video_cell() {
        assert_eq!(video_key(" "), Some(VideoKey::PlayPause));
        assert_eq!(video_key("ArrowLeft"), Some(VideoKey::Previous));
        assert_eq!(video_key("ArrowUp"), Some(VideoKey::Previous));
        assert_eq!(video_key("ArrowRight"), Some(VideoKey::Next));
        assert_eq!(video_key("ArrowDown"), Some(VideoKey::Next));
        assert_eq!(video_key("Home"), Some(VideoKey::First));
        assert_eq!(video_key("End"), Some(VideoKey::Last));
        assert_eq!(video_key("["), Some(VideoKey::Slower));
        assert_eq!(video_key("]"), Some(VideoKey::Faster));
        assert_eq!(video_key("R"), Some(VideoKey::Fit));
        assert_eq!(video_key("i"), None);
        assert_eq!(video_key("k"), None);
    }

    #[test]
    fn video_keys_cross_between_modules_by_number() {
        for key in VideoKey::ALL {
            assert_eq!(VideoKey::from_code(key.code()), Some(key));
        }
        let codes: std::collections::HashSet<u32> =
            VideoKey::ALL.iter().map(|k| k.code()).collect();
        assert_eq!(codes.len(), VideoKey::ALL.len());
        assert_eq!(VideoKey::from_code(8), None);
    }

    #[test]
    fn picture_fits_zooms_about_the_pointer_and_pans() {
        let canvas = (400.0, 300.0);
        // A 192 × 144 picture fits the height... and the width: 4:3 both.
        let fit = placement(&VideoView::default(), canvas, (192.0, 144.0));
        assert_eq!(fit, (0.0, 0.0, 400.0, 300.0));
        // A wide one is letterboxed.
        let wide = placement(&VideoView::default(), canvas, (400.0, 100.0));
        assert_eq!(wide, (0.0, 100.0, 400.0, 100.0));
        // Zoomed ×2 about a point: that point stays on the same pixel.
        let at = (100.0, 75.0);
        let view = zoom_at(&VideoView::default(), 2.0, at, canvas);
        assert_eq!(view.zoom, 2.0);
        let (x, y, w, h) = placement(&view, canvas, (192.0, 144.0));
        let (u, v) = ((at.0 - x) / w, (at.1 - y) / h);
        assert!((u - 0.25).abs() < 1e-9 && (v - 0.25).abs() < 1e-9);
        // Within 1 to 8; back at 1, centred again.
        assert_eq!(zoom_at(&view, 100.0, at, canvas).zoom, MAX_ZOOM);
        assert_eq!(zoom_at(&view, 0.1, at, canvas), VideoView::default());
        assert_eq!(zoom_at(&view, f64::NAN, at, canvas), view);
        // Nothing to place in an empty canvas.
        assert_eq!(
            placement(&view, (0.0, 0.0), (192.0, 144.0)),
            (0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn times_are_minutes_seconds_and_hundredths() {
        assert_eq!(format_time(0.0), "00:00.00");
        assert_eq!(format_time(1_880_000.0), "00:01.88");
        assert_eq!(format_time(61_234_567.0), "01:01.23");
        assert_eq!(format_time(3_723_450_000.0), "1:02:03.45");
        assert_eq!(format_time(-5.0), "00:00.00");
        assert_eq!(short_duration(1.92), "0:02");
        assert_eq!(short_duration(3725.0), "1:02:05");
    }

    fn meta(extra: serde_json::Value) -> InstanceMeta {
        let mut v = serde_json::json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["3"]}
        });
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
    }

    #[test]
    fn duration_from_the_attributes() {
        let frames = serde_json::json!({"vr": "IS", "Value": [48]});
        let m = meta(serde_json::json!({
            "00280008": frames, "00181063": {"vr": "DS", "Value": [40.0]}
        }));
        assert!((duration_hint(&m).unwrap() - 1.92).abs() < 1e-9);
        let m = meta(serde_json::json!({
            "00280008": frames, "00180040": {"vr": "IS", "Value": [25]}
        }));
        assert!((duration_hint(&m).unwrap() - 1.92).abs() < 1e-9);
        assert_eq!(
            duration_hint(&meta(serde_json::json!({"00280008": frames}))),
            None
        );
        assert_eq!(duration_hint(&meta(serde_json::json!({}))), None);
    }

    #[test]
    fn retrieval_order_is_bulk_data_then_part10_then_frame() {
        let with_uri = meta(serde_json::json!({
            "7FE00010": {"vr": "OB", "BulkDataURI": "http://pacs/dicom-web/studies/1/bulk/7fe00010"}
        }));
        assert_eq!(
            retrieval_steps(&with_uri),
            [
                Retrieval::BulkData("http://pacs/dicom-web/studies/1/bulk/7fe00010".into()),
                Retrieval::Part10,
                Retrieval::Frame
            ]
        );
        // A syntax the server does not know (Orthanc, `.102.1`): no URI.
        assert_eq!(
            retrieval_steps(&meta(serde_json::json!({"7FE00010": {"vr": "OB"}}))),
            [Retrieval::Part10, Retrieval::Frame]
        );
    }

    #[test]
    fn download_names_and_types() {
        assert_eq!(
            download_name(
                "H.264 Baseline (Annex B)",
                None,
                Container::AnnexB,
                VideoCodec::H264
            ),
            "H_264_Baseline_Annex_B.h264"
        );
        assert_eq!(
            download_name("", Some(2), Container::MpegTs, VideoCodec::H264),
            "video_2.ts"
        );
        assert_eq!(download_mime(Container::Mp4, VideoCodec::H264), "video/mp4");
        assert_eq!(
            download_mime(Container::AnnexB, VideoCodec::Hevc),
            "video/h265"
        );
        assert_eq!(
            download_mime(Container::Mpeg2Es, VideoCodec::Mpeg2),
            "video/mpeg"
        );
    }
}
