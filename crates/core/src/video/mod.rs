//! Encapsulated video (BF-13, PS3.5 8.2.5 to 8.2.12): which instances are
//! videos, the stream of an instance (Part 10 or the parts of its Pixel
//! Data), its container (H.264/HEVC Annex B byte stream, MPEG-2 transport
//! or program stream, non-fragmented MP4, MPEG-2 video elementary stream),
//! its parameter sets (size, profile, level, colour description, timing)
//! and WebCodecs codec string, and the index of its access units (range,
//! key, decoding and presentation order, time) that a decoder is fed from
//! by [`plan_seek`]. The browser decodes H.264 and HEVC (WebCodecs); MPEG-2
//! is decoded in software by [`Mpeg2Decoder`] (the decoder vendored from
//! ArtCraft, `oxideviewer-mpeg2`, behind the audit's guards).
//!
//! Every parser is bounded ([`MAX_VIDEO_BYTES`], [`MAX_VIDEO_UNITS`]) and
//! returns an error or a note, never a panic, on a forged stream. The
//! stream decides over the DICOM attributes (PS3.5 8.2.5: « those
//! explicitly specified in the compressed data stream should be used »):
//! the number of frames is the index's, a different `NumberOfFrames` is
//! said ([`VideoNote::FramesMismatch`]).

mod annexb;
mod bits;
mod encapsulated;
mod h264;
mod hevc;
mod mp4;
mod mpeg2;
mod mpeg2_decode;
mod seek;
#[cfg(test)]
mod tests;
mod ts;

use std::borrow::Cow;
use std::ops::Range;

use dicom_dictionary_std::tags;
use serde::{Deserialize, Serialize};

use crate::json::DicomJson;
use crate::study::{InstanceMeta, Photometric};

pub use encapsulated::{EncapsulatedVideo, encapsulated_stream, join_bulk_parts, join_fragments};
pub use mpeg2::MAX_MPEG2_SIZE;
pub use mpeg2_decode::{MPEG2_RESERVE, Mpeg2Decoder, Mpeg2Error, Mpeg2Frame};
pub use seek::{DecoderState, SeekPlan, plan_seek, start_key};

/// Bytes of one video stream at most (512 MiB): beyond, the instance is
/// refused, while it is received when its size is not announced.
pub const MAX_VIDEO_BYTES: usize = 512 << 20;
/// Access units of one stream at most (2^20: 4 h 51 at 60 frames per
/// second), as [`crate::study::MAX_FRAMES`].
pub const MAX_VIDEO_UNITS: usize = 1 << 20;
/// Frame rate when nothing gives one (said by [`VideoNote::DefaultFrameRate`]).
pub const DEFAULT_FRAME_RATE: f64 = 25.0;

/// The video codecs of DICOM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    /// MPEG-1 or MPEG-2 video (H.262).
    Mpeg2,
    /// MPEG-4 AVC / H.264.
    H264,
    /// HEVC / H.265.
    Hevc,
}

impl VideoCodec {
    pub fn name(self) -> &'static str {
        match self {
            VideoCodec::Mpeg2 => "MPEG-2",
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "H.265",
        }
    }

    /// File extension of the raw elementary stream.
    pub fn extension(self) -> &'static str {
        match self {
            VideoCodec::Mpeg2 => "m2v",
            VideoCodec::H264 => "h264",
            VideoCodec::Hevc => "hevc",
        }
    }
}

/// What a video transfer syntax says of the views it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stereo {
    /// One view.
    None,
    /// `.105`: stereoscopic 3D frame packing (side by side, top and
    /// bottom…): the packed picture is shown as decoded.
    FramePacked,
    /// `.106`: Stereo High (MVC): the base view only.
    Mvc,
}

/// A video transfer syntax (PS3.5 A.4.5 to A.4.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoSyntax {
    pub codec: VideoCodec,
    /// The stream may span several fragments (`.1` syntaxes, HEVC).
    pub fragmentable: bool,
    pub stereo: Stereo,
}

/// The video syntax of transfer syntax `uid`.
pub fn video_syntax(uid: &str) -> Option<VideoSyntax> {
    let uid = uid.trim().trim_end_matches('\0');
    let (base, fragmentable) = match uid.strip_suffix(".1") {
        Some(base) if base.starts_with("1.2.840.10008.1.2.4.1") => (base, true),
        _ => (uid, false),
    };
    let syntax = |codec, stereo| VideoSyntax {
        codec,
        fragmentable,
        stereo,
    };
    Some(match base {
        "1.2.840.10008.1.2.4.100" | "1.2.840.10008.1.2.4.101" => {
            syntax(VideoCodec::Mpeg2, Stereo::None)
        }
        "1.2.840.10008.1.2.4.102" | "1.2.840.10008.1.2.4.103" | "1.2.840.10008.1.2.4.104" => {
            syntax(VideoCodec::H264, Stereo::None)
        }
        "1.2.840.10008.1.2.4.105" => syntax(VideoCodec::H264, Stereo::FramePacked),
        "1.2.840.10008.1.2.4.106" => syntax(VideoCodec::H264, Stereo::Mvc),
        // HEVC is fragmentable by definition (8.2.10): no `.1` variant.
        "1.2.840.10008.1.2.4.107" | "1.2.840.10008.1.2.4.108" if !fragmentable => VideoSyntax {
            codec: VideoCodec::Hevc,
            fragmentable: true,
            stereo: Stereo::None,
        },
        _ => return None,
    })
}

/// Whether `uid` is one of the video transfer syntaxes.
pub fn is_video_syntax(uid: &str) -> bool {
    video_syntax(uid).is_some()
}

/// SOP classes of video images (VL Video Endoscopic, Microscopic,
/// Photographic: PS3.3 A.32.5 to A.32.7).
pub const VIDEO_SOP_CLASSES: [&str; 3] = [
    "1.2.840.10008.5.1.4.1.1.77.1.1.1",
    "1.2.840.10008.5.1.4.1.1.77.1.2.1",
    "1.2.840.10008.5.1.4.1.1.77.1.4.1",
];

/// Lossy Image Compression Method values of the video codecs (PS3.3
/// C.7.6.1.1.5.1).
const VIDEO_METHODS: [(&str, VideoCodec); 3] = [
    ("ISO_13818_2", VideoCodec::Mpeg2),
    ("ISO_14496_10", VideoCodec::H264),
    ("ISO_23008_2", VideoCodec::Hevc),
];

/// Why an instance is taken for a video before its stream is received.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCandidate {
    /// Its metadata give a video transfer syntax.
    Syntax(VideoSyntax),
    /// No syntax given (Orthanc): a video SOP class.
    SopClass,
    /// No syntax given: `YBR_PARTIAL_420`, which only the MPEG-2, H.264 and
    /// HEVC syntaxes use (PS3.3 C.7.6.3.1.2).
    Photometric,
    /// No syntax given: the last Lossy Image Compression Method (the
    /// compression the pixels have now, PS3.3 C.7.6.1.1.5) is a video
    /// codec, on a multi-frame image of a class that is not a still image
    /// one (an ultrasound clip).
    LossyMethod(VideoCodec),
}

/// Image classes of single pictures, never a video whatever their Lossy
/// Image Compression Method says (a JPEG still grabbed from an H.264
/// endoscopy keeps `ISO_14496_10` before `ISO_10918_1`): VL Endoscopic,
/// Microscopic, Slide-Coordinates Microscopic and Photographic Image,
/// Ultrasound Image, Secondary Capture.
const STILL_IMAGE_CLASSES: [&str; 6] = [
    "1.2.840.10008.5.1.4.1.1.77.1.1",
    "1.2.840.10008.5.1.4.1.1.77.1.2",
    "1.2.840.10008.5.1.4.1.1.77.1.3",
    "1.2.840.10008.5.1.4.1.1.77.1.4",
    "1.2.840.10008.5.1.4.1.1.6.1",
    "1.2.840.10008.5.1.4.1.1.7",
];

/// Whether instance `meta` is a video, before its stream is received: its
/// transfer syntax when the metadata give one (a non-video syntax says it
/// is not), else its SOP class, `YBR_PARTIAL_420`, or, last, Lossy Image
/// Compression Method ([`VideoCandidate::LossyMethod`]: its last value,
/// on a multi-frame image of a class not in [`STILL_IMAGE_CLASSES`]).
/// Once received, the stream decides: a candidate whose stream is no
/// video is said (`index_video` fails).
pub fn video_candidate(meta: &InstanceMeta) -> Option<VideoCandidate> {
    if let Some(uid) = meta.stored_syntax() {
        return video_syntax(&uid).map(VideoCandidate::Syntax);
    }
    let class = meta.sop_class_uid.trim_end_matches('\0').trim();
    if VIDEO_SOP_CLASSES.contains(&class) {
        return Some(VideoCandidate::SopClass);
    }
    let pixel = meta.pixel.as_ref();
    if pixel
        .is_some_and(|p| matches!(&p.photometric, Photometric::Other(v) if v == "YBR_PARTIAL_420"))
    {
        return Some(VideoCandidate::Photometric);
    }
    if STILL_IMAGE_CLASSES.contains(&class) || !pixel.is_some_and(|p| p.number_of_frames > 1) {
        return None;
    }
    let methods = meta.raw.strings(tags::LOSSY_IMAGE_COMPRESSION_METHOD);
    let last = methods
        .iter()
        .flat_map(|m| m.split('\\'))
        .map(str::trim)
        .rfind(|m| !m.is_empty())?;
    VIDEO_METHODS
        .iter()
        .find(|(name, _)| last == *name)
        .map(|(_, codec)| VideoCandidate::LossyMethod(*codec))
}

pub fn is_video_candidate(meta: &InstanceMeta) -> bool {
    video_candidate(meta).is_some()
}

/// The colour description of a stream (ITU-T H.273 code points, as the
/// VUI, the MPEG-2 sequence display extension or an MP4 `colr` box say
/// them); `None` where the stream says nothing or « unspecified » (2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoColor {
    pub primaries: Option<u8>,
    pub transfer: Option<u8>,
    pub matrix: Option<u8>,
    pub full_range: Option<bool>,
}

/// A colour space as WebCodecs' `VideoColorSpaceInit` names it, to pass to
/// `VideoDecoder.configure` (Chromium ignores the VUI and assumes BT.709
/// otherwise, BF-13 task 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorSpace {
    pub primaries: &'static str,
    pub transfer: &'static str,
    pub matrix: &'static str,
    pub full_range: bool,
    /// Every field came from the stream (none defaulted).
    pub from_stream: bool,
}

fn web_primaries(code: u8) -> Option<&'static str> {
    Some(match code {
        1 => "bt709",
        5 => "bt470bg",
        6 | 7 => "smpte170m",
        9 => "bt2020",
        12 => "smpte432",
        _ => return None,
    })
}

fn web_transfer(code: u8) -> Option<&'static str> {
    Some(match code {
        1 | 14 | 15 => "bt709",
        6 => "smpte170m",
        8 => "linear",
        13 => "iec61966-2-1",
        16 => "pq",
        18 => "hlg",
        _ => return None,
    })
}

fn web_matrix(code: u8) -> Option<&'static str> {
    Some(match code {
        0 => "rgb",
        1 => "bt709",
        5 => "bt470bg",
        6 => "smpte170m",
        9 => "bt2020-ncl",
        _ => return None,
    })
}

impl VideoColor {
    /// The colour space to decode with: each field from the stream when it
    /// gives one WebCodecs knows, else the convention of encoders for
    /// untagged video, BT.601 (SMPTE 170M) under 720 lines and BT.709 from
    /// 720 lines, limited range.
    pub fn color_space(&self, height: u32) -> ColorSpace {
        let default = if height < 720 { "smpte170m" } else { "bt709" };
        let primaries = self.primaries.and_then(web_primaries);
        let transfer = self.transfer.and_then(web_transfer);
        let matrix = self.matrix.and_then(web_matrix);
        ColorSpace {
            primaries: primaries.unwrap_or(default),
            transfer: transfer.unwrap_or(default),
            matrix: matrix.unwrap_or(default),
            full_range: self.full_range.unwrap_or(false),
            from_stream: primaries.is_some()
                && transfer.is_some()
                && matrix.is_some()
                && self.full_range.is_some(),
        }
    }
}

/// The VUI fields read here.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Vui {
    pub sample_aspect: Option<(u32, u32)>,
    pub color: VideoColor,
    /// `num_units_in_tick`, `time_scale`.
    pub timing: Option<(u32, u32)>,
}

/// The coding type of a picture (of its first slice).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PictureKind {
    I,
    P,
    B,
    Unknown,
}

/// A track of the container that is not the video read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Audio,
    /// Another video track.
    Video,
    /// Data, text, timecode…
    Data,
}

/// What the parameter sets of a stream say.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StreamInfo {
    pub codec: VideoCodec,
    pub codec_string: String,
    pub profile: u32,
    pub level: u32,
    pub coded: (u32, u32),
    pub visible: (u32, u32),
    pub sample_aspect: Option<(u32, u32)>,
    pub bit_depth: u32,
    pub chroma_format: u32,
    pub color: VideoColor,
    pub frame_rate: Option<f64>,
    pub frame_packing: Option<u8>,
}

/// One picture of an elementary stream, as a codec module finds it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Picture {
    pub range: Range<usize>,
    pub key: bool,
    pub kind: PictureKind,
    /// Presentation order: (period between POC resets or GOPs, POC or
    /// temporal reference).
    pub order: (u32, i64),
    pub parameter_sets: bool,
}

/// What a codec module finds in an elementary stream.
#[derive(Debug, Clone)]
pub(crate) struct EsIndex {
    pub info: StreamInfo,
    pub pictures: Vec<Picture>,
    /// The parameter set NAL units (or MPEG-2 sequence header) before the
    /// first picture, Annex B.
    pub parameter_sets: Vec<u8>,
    /// MVC NAL units of other views met (H.264).
    pub mvc: bool,
}

/// The container of a video stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container {
    /// H.264 or HEVC byte stream (Annex B). Not conformant for the H.264
    /// and HEVC syntaxes, which want TS or MP4, but written by encoders:
    /// read without a word.
    AnnexB,
    /// MPEG-2 transport stream.
    MpegTs,
    /// MPEG-2 program stream.
    MpegPs,
    /// ISO base media file (MP4), not fragmented.
    Mp4,
    /// MPEG-1/2 video elementary stream.
    Mpeg2Es,
}

impl Container {
    /// File extension of a stream in this container (`codec` for raw
    /// elementary streams).
    pub fn extension(self, codec: VideoCodec) -> &'static str {
        match self {
            Container::MpegTs => "ts",
            Container::MpegPs => "mpg",
            Container::Mp4 => "mp4",
            Container::AnnexB | Container::Mpeg2Es => codec.extension(),
        }
    }
}

/// The container of `stream`, from its first bytes.
pub fn detect_container(stream: &[u8]) -> Option<Container> {
    if ts::is_ts(stream) {
        return Some(Container::MpegTs);
    }
    if mp4::is_mp4(stream) {
        return Some(Container::Mp4);
    }
    let code = annexb::find_start_code(stream, 0)?;
    // Only zero bytes may come before the first start code.
    if stream[..code].iter().any(|&b| b != 0) {
        return None;
    }
    match stream.get(code + 3)? {
        0xBA => Some(Container::MpegPs),
        0xB3 => Some(Container::Mpeg2Es),
        _ => Some(Container::AnnexB),
    }
}

/// The H.264 or HEVC codec of an Annex B stream, from its first NAL units:
/// an HEVC VPS (`40 01`), or an H.264 SPS.
fn sniff_nal_codec(stream: &[u8]) -> Option<VideoCodec> {
    for nal in annexb::nal_units(stream).take(16) {
        let b = &stream[nal.payload];
        match b {
            [0x40, 0x01, ..] | [0x42, 0x01, ..] => return Some(VideoCodec::Hevc),
            [h, ..] if h & 0x80 == 0 && h & 0x1F == 7 && h & 0x60 != 0 => {
                return Some(VideoCodec::H264);
            }
            _ => {}
        }
    }
    None
}

/// What the DICOM attributes say of the timing of a video.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TimingHints {
    /// Frame Time (0018,1063), ms.
    pub frame_time_ms: Option<f64>,
    /// Cine Rate (0018,0040), frames per second.
    pub cine_rate: Option<f64>,
    /// Frame Time Vector (0018,1065), ms between a frame and the one
    /// before (0 for the first).
    pub frame_time_vector_ms: Vec<f64>,
    /// Number of Frames (0028,0008).
    pub number_of_frames: Option<u32>,
}

impl TimingHints {
    pub fn from_json(ds: &DicomJson) -> TimingHints {
        TimingHints {
            frame_time_ms: ds.f64(tags::FRAME_TIME),
            cine_rate: ds.f64(tags::CINE_RATE),
            frame_time_vector_ms: ds.f64s(tags::FRAME_TIME_VECTOR),
            number_of_frames: ds.u32(tags::NUMBER_OF_FRAMES),
        }
    }

    pub fn from_meta(meta: &InstanceMeta) -> TimingHints {
        TimingHints::from_json(&meta.raw)
    }
}

/// Where the times of the frames come from, first that applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimingSource {
    /// MP4 `stts`/`ctts` or the PTS of a transport or program stream.
    Container,
    FrameTime,
    CineRate,
    FrameTimeVector,
    /// The stream's VUI timing (H.264, HEVC) or frame rate code (MPEG-2).
    Stream,
    /// [`DEFAULT_FRAME_RATE`].
    Default,
}

/// One access unit: a coded frame (two field pictures count as one).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessUnit {
    /// Its bytes in [`Video::data`]: Annex B (start codes) for a byte
    /// stream or a transport stream, length-prefixed NAL units for MP4
    /// (with [`VideoIndex::description`]).
    pub range: Range<usize>,
    /// Decoding may start here: an IDR (H.264), an IRAP (HEVC), an I
    /// picture (MPEG-2), a sync sample that holds one (MP4). Its leading
    /// pictures (presented before it, decoded after) may still need the
    /// key before it ([`plan_seek`]).
    pub key: bool,
    pub kind: PictureKind,
    /// Its rank in decoding order (its index in [`VideoIndex::units`]).
    pub decode: u32,
    /// Its rank in presentation order: the frame number shown, from 0.
    pub present: u32,
    /// Presentation time from the first frame, µs: the timestamp to give
    /// its chunk, strictly increasing with `present`.
    pub time_us: i64,
    /// It holds the sequence parameter sets (or sequence header).
    pub parameter_sets: bool,
}

/// What a video stream holds, and the order of its access units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoIndex {
    pub container: Container,
    pub codec: VideoCodec,
    /// WebCodecs codec string: `avc1.PPCCLL`, `hev1.…`/`hvc1.…`, `mp4v.6x`
    /// for MPEG-2 (which no browser decodes).
    pub codec_string: String,
    pub profile: u32,
    pub level: u32,
    /// Decoded picture size (whole macroblocks or coding blocks).
    pub coded: (u32, u32),
    /// Size once cropped (frame cropping, conformance window): what is
    /// shown.
    pub visible: (u32, u32),
    /// Sample (pixel) aspect ratio, when the stream gives one.
    pub sample_aspect: Option<(u32, u32)>,
    pub bit_depth: u32,
    pub chroma_format: u32,
    pub color: VideoColor,
    /// The `avcC`/`hvcC` record of an MP4 file, WebCodecs' `description`
    /// (its chunks are then length-prefixed); `None` for Annex B chunks.
    pub description: Option<Vec<u8>>,
    /// In decoding order.
    pub units: Vec<AccessUnit>,
    /// Decoding rank of each frame, in presentation order.
    pub presentation: Vec<u32>,
    /// Mean frame duration, µs.
    pub frame_duration_us: f64,
    pub timing: TimingSource,
    /// The largest number of frames decoded before a frame that is
    /// presented after it: how far a decoder may have to read past a frame
    /// before it outputs it.
    pub reorder_depth: u32,
    /// Annex B parameter sets (or MPEG-2 sequence header) to put before a
    /// key that lacks them, after a restart ([`Video::key_chunk`]).
    pub parameter_sets: Vec<u8>,
    pub notes: Vec<VideoNote>,
}

/// What a stream says that the cell may tell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VideoNote {
    /// Other tracks of the container, not read (`video-audio-ignored`).
    IgnoredTracks { audio: usize, other: usize },
    /// The stream is cut: the complete units only are indexed.
    Truncated { complete: usize },
    /// `NumberOfFrames` is not the index's (which decides,
    /// `video-frames-mismatch`).
    FramesMismatch { declared: u32, indexed: usize },
    /// Nothing gave a frame rate: [`DEFAULT_FRAME_RATE`].
    DefaultFrameRate,
    /// The transfer syntax names another codec than the stream holds.
    CodecMismatch {
        syntax: VideoCodec,
        stream: VideoCodec,
    },
    /// MVC (`.106`): the other views are left out, the base view shown.
    BaseViewOnly,
    /// 3D frame packing (`.105`): the packed picture is shown as decoded;
    /// `arrangement` is `frame_packing_arrangement_type` (3 side by side,
    /// 4 top and bottom…) when the stream's SEI says it.
    FramePacked { arrangement: Option<u8> },
    /// Units before the first key, which no decoder can start from, left
    /// out.
    BeforeFirstKey { dropped: usize },
    /// Units of a transport or program stream without PTS: the order comes
    /// from the stream (POC), the times from the frame rate.
    PtsMissing { units: usize },
}

/// Why a video stream cannot be indexed (or extracted).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VideoError {
    #[error("vidéo trop grande : {bytes} octets (au plus {max})")]
    TooLarge { bytes: usize, max: usize },
    #[error("vidéo de plus de {0} images")]
    TooManyUnits(usize),
    #[error("conteneur vidéo inconnu")]
    UnknownContainer,
    #[error("MP4 fragmenté non pris en charge")]
    FragmentedMp4,
    #[error("MP4 sans boîte moov (fichier tronqué ?)")]
    NoMovieBox,
    #[error("aucune piste vidéo")]
    NoVideoTrack,
    #[error("codec vidéo non pris en charge : {0}")]
    UnsupportedCodec(String),
    #[error("aucun jeu de paramètres {} lisible", .0.name())]
    NoParameterSets(VideoCodec),
    #[error("ordre d'images H.264 non pris en charge (pic_order_cnt_type 1)")]
    PocType1,
    #[error("aucune image clé : la vidéo ne peut pas être décodée")]
    NoKeyFrame,
    #[error("vidéo mal formée : {0}")]
    Malformed(&'static str),
    #[error("fichier DICOM illisible : {0}")]
    Part10(String),
    #[error("syntaxe de transfert {0} : pas une vidéo")]
    NotVideoSyntax(String),
    #[error("pas de données de pixels encapsulées")]
    NotEncapsulated,
}

/// A video stream and its index.
#[derive(Debug, Clone, PartialEq)]
pub struct Video {
    /// The bytes the units' ranges point into: the stream itself (Annex B,
    /// MP4, MPEG-2 elementary stream), the elementary stream of its video
    /// track (TS, PS), or the base view (MVC).
    pub data: Vec<u8>,
    pub index: VideoIndex,
}

impl Video {
    /// The chunk of the unit of decoding rank `decode`.
    pub fn chunk(&self, decode: usize) -> &[u8] {
        self.index
            .units
            .get(decode)
            .and_then(|u| self.data.get(u.range.clone()))
            .unwrap_or(&[])
    }

    /// The chunk of key `decode` for a decoder that starts there: with the
    /// stream's first parameter sets before it when it has none of its own
    /// (an Annex B stream that gives them once, at its start).
    pub fn key_chunk(&self, decode: usize) -> Cow<'_, [u8]> {
        let chunk = self.chunk(decode);
        let unit = self.index.units.get(decode);
        let needs = unit.is_some_and(|u| !u.parameter_sets)
            && self.index.description.is_none()
            && !self.index.parameter_sets.is_empty();
        if needs {
            let mut out = self.index.parameter_sets.clone();
            out.extend_from_slice(chunk);
            Cow::Owned(out)
        } else {
            Cow::Borrowed(chunk)
        }
    }
}

impl VideoIndex {
    /// Frames of the video.
    pub fn frames(&self) -> usize {
        self.presentation.len()
    }

    /// The unit shown as frame `present`.
    pub fn frame(&self, present: usize) -> Option<&AccessUnit> {
        self.units.get(*self.presentation.get(present)? as usize)
    }

    /// Length of the video, µs: the last frame's time plus a frame.
    pub fn duration_us(&self) -> f64 {
        self.presentation
            .last()
            .and_then(|&d| self.units.get(d as usize))
            .map_or(0.0, |u| u.time_us as f64 + self.frame_duration_us)
    }

    /// The frame shown at `time_us` from the start: the last one whose
    /// time is not after it (the first before it).
    pub fn frame_at_time(&self, time_us: f64) -> usize {
        let times = |p: usize| self.frame(p).map_or(0, |u| u.time_us) as f64;
        let n = self.frames();
        if n == 0 {
            return 0;
        }
        // Binary search on the presentation times.
        let (mut lo, mut hi) = (0usize, n);
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if times(mid) <= time_us {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// The frame whose chunk carried timestamp `time_us` (what a decoded
    /// frame comes back with).
    pub fn frame_of_timestamp(&self, time_us: i64) -> Option<usize> {
        let n = self.frames();
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let t = self.frame(mid)?.time_us;
            match t.cmp(&time_us) {
                std::cmp::Ordering::Equal => return Some(mid),
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }

    /// The colour space to configure the decoder with
    /// ([`VideoColor::color_space`] at the visible height).
    pub fn color_space(&self) -> ColorSpace {
        self.color.color_space(self.visible.1)
    }

    /// Display size: the visible size, its width scaled by the sample
    /// aspect ratio (as WebCodecs' `displayWidth`).
    pub fn display(&self) -> (u32, u32) {
        let (w, h) = self.visible;
        match self.sample_aspect {
            Some((sw, sh)) if sw > 0 && sh > 0 && sw != sh => {
                let width = (f64::from(w) * f64::from(sw) / f64::from(sh)).round();
                (width.clamp(1.0, f64::from(u16::MAX) * 4.0) as u32, h)
            }
            _ => (w, h),
        }
    }
}

/// Unwraps 33-bit PTS around the first one.
fn unwrap_pts(pts: u64, first: u64) -> i64 {
    const WRAP: i64 = 1 << 33;
    let d = (pts as i64 - first as i64).rem_euclid(WRAP);
    if d > WRAP / 2 { d - WRAP } else { d }
}

/// A frame duration in µs from the DICOM attributes, first that applies,
/// with the frame times when Frame Time Vector gives them all.
fn hinted_timing(
    hints: &TimingHints,
    frames: usize,
) -> Option<(TimingSource, f64, Option<Vec<f64>>)> {
    let plausible_ms = |ms: f64| ms.is_finite() && ms > 0.0 && ms <= 10_000.0;
    if let Some(ms) = hints.frame_time_ms.filter(|&ms| plausible_ms(ms)) {
        return Some((TimingSource::FrameTime, ms * 1000.0, None));
    }
    if let Some(rate) = hints
        .cine_rate
        .filter(|r| r.is_finite() && *r > 0.0 && *r <= 1000.0)
    {
        return Some((TimingSource::CineRate, 1e6 / rate, None));
    }
    let v = &hints.frame_time_vector_ms;
    if v.len() >= 2 && v[1..].iter().all(|&ms| plausible_ms(ms)) {
        let mean = v[1..].iter().sum::<f64>() / (v.len() - 1) as f64 * 1000.0;
        let times = (v.len() == frames).then(|| {
            let mut t = 0.0;
            v.iter()
                .enumerate()
                .map(|(k, &ms)| {
                    if k > 0 {
                        t += ms * 1000.0;
                    }
                    t
                })
                .collect()
        });
        return Some((TimingSource::FrameTimeVector, mean, times));
    }
    None
}

/// Indexes the video stream `stream` (its whole Pixel Data value), whose
/// transfer syntax is `syntax` when known, with the timing the DICOM
/// attributes give (`hints`).
pub fn index_video(
    stream: Vec<u8>,
    syntax: Option<&VideoSyntax>,
    hints: &TimingHints,
) -> Result<Video, VideoError> {
    if stream.len() > MAX_VIDEO_BYTES {
        return Err(VideoError::TooLarge {
            bytes: stream.len(),
            max: MAX_VIDEO_BYTES,
        });
    }
    let container = detect_container(&stream).ok_or(VideoError::UnknownContainer)?;
    let mut notes = Vec::new();
    let expected = syntax.map(|s| s.codec);
    let mut truncated = false;
    // Units in decoding order: (picture, timestamp in `scale` units).
    let (data, es, times, scale, others, description) = match container {
        Container::Mp4 => {
            let v = mp4::demux(&stream)?;
            truncated = v.truncated;
            let mut pictures = Vec::with_capacity(v.samples.len());
            let mut times = Vec::with_capacity(v.samples.len());
            for s in &v.samples {
                let bytes = &stream[s.offset..s.offset + s.size];
                let key = s.sync
                    && match v.info.codec {
                        VideoCodec::H264 => {
                            mp4::nal_types(bytes, v.length_size, false).contains(&5)
                        }
                        VideoCodec::Hevc => mp4::nal_types(bytes, v.length_size, true)
                            .iter()
                            .any(|t| (16..=23).contains(t)),
                        VideoCodec::Mpeg2 => true,
                    };
                pictures.push(Picture {
                    range: s.offset..s.offset + s.size,
                    key,
                    kind: if key {
                        PictureKind::I
                    } else {
                        PictureKind::Unknown
                    },
                    order: (0, 0),
                    parameter_sets: false,
                });
                times.push(Some(s.cts));
            }
            let es = EsIndex {
                info: v.info,
                pictures,
                parameter_sets: Vec::new(),
                mvc: false,
            };
            (
                stream,
                es,
                times,
                f64::from(v.timescale),
                v.other_tracks,
                v.description,
            )
        }
        Container::MpegTs | Container::MpegPs => {
            let d = if container == Container::MpegTs {
                ts::demux_ts(&stream)
            } else {
                ts::demux_ps(&stream)
            };
            drop(stream);
            truncated = d.truncated;
            let codec = match detect_container(&d.es) {
                Some(Container::Mpeg2Es) => Some(VideoCodec::Mpeg2),
                Some(Container::AnnexB) => sniff_nal_codec(&d.es).or(d.codec).or(expected),
                _ => None,
            }
            .ok_or(VideoError::NoVideoTrack)?;
            let es = index_es(&d.es, codec)?;
            let mut es = es;
            if truncated {
                // The units of the last PES packet may lack their end.
                let last = d.pes.last().map_or(0, |(at, _)| *at);
                es.pictures.retain(|p| p.range.start < last);
            }
            // A PTS goes to the first unit that starts in its PES packet
            // (2.4.3.7).
            let mut times = vec![None; es.pictures.len()];
            let mut k = 0usize;
            let first = d.pes.iter().find_map(|(_, p)| *p);
            for (j, (at, pts)) in d.pes.iter().enumerate() {
                let end = d.pes.get(j + 1).map_or(usize::MAX, |(next, _)| *next);
                while k < es.pictures.len() && es.pictures[k].range.start < *at {
                    k += 1;
                }
                if k < es.pictures.len()
                    && es.pictures[k].range.start < end
                    && let (Some(pts), Some(first)) = (pts, first)
                {
                    times[k] = Some(unwrap_pts(*pts, first));
                }
            }
            (d.es, es, times, 90_000.0, d.other_tracks, None)
        }
        Container::AnnexB | Container::Mpeg2Es => {
            let codec = if container == Container::Mpeg2Es {
                VideoCodec::Mpeg2
            } else {
                sniff_nal_codec(&stream)
                    .or(expected.filter(|c| *c != VideoCodec::Mpeg2))
                    .ok_or(VideoError::NoParameterSets(
                        expected.unwrap_or(VideoCodec::H264),
                    ))?
            };
            let mut es = index_es(&stream, codec)?;
            let mut data = stream;
            if es.mvc {
                data = h264::base_view(&data);
                es = index_es(&data, codec)?;
                notes.push(VideoNote::BaseViewOnly);
            }
            let n = es.pictures.len();
            (data, es, vec![None; n], 1.0, Vec::new(), None)
        }
    };
    let info = es.info.clone();
    if let Some(expected) = expected
        && expected != info.codec
    {
        notes.push(VideoNote::CodecMismatch {
            syntax: expected,
            stream: info.codec,
        });
    }
    if syntax.is_some_and(|s| s.stereo == Stereo::FramePacked) || info.frame_packing.is_some() {
        notes.push(VideoNote::FramePacked {
            arrangement: info.frame_packing,
        });
    }
    if syntax.is_some_and(|s| s.stereo == Stereo::Mvc) && !notes.contains(&VideoNote::BaseViewOnly)
    {
        notes.push(VideoNote::BaseViewOnly);
    }
    let audio = others.iter().filter(|t| **t == TrackKind::Audio).count();
    if !others.is_empty() {
        notes.push(VideoNote::IgnoredTracks {
            audio,
            other: others.len() - audio,
        });
    }
    // Units before the first key cannot be decoded.
    let first_key = es
        .pictures
        .iter()
        .position(|p| p.key)
        .ok_or(VideoError::NoKeyFrame)?;
    let mut pictures = es.pictures;
    let mut times = times;
    if first_key > 0 {
        pictures.drain(..first_key);
        times.drain(..first_key);
        notes.push(VideoNote::BeforeFirstKey { dropped: first_key });
    }
    let n = pictures.len();
    if truncated {
        notes.push(VideoNote::Truncated { complete: n });
    }
    // Presentation order: container times when every unit has one, else
    // the stream's order (POC, temporal reference).
    let timed = times.iter().all(Option::is_some) && container != Container::AnnexB;
    let missing = times.iter().filter(|t| t.is_none()).count();
    if matches!(container, Container::MpegTs | Container::MpegPs) && missing > 0 {
        notes.push(VideoNote::PtsMissing { units: missing });
    }
    let mut order: Vec<usize> = (0..n).collect();
    if timed {
        order.sort_by_key(|&d| (times[d].unwrap_or(0), d));
    } else {
        order.sort_by_key(|&d| (pictures[d].order, d));
    }
    let mut present = vec![0u32; n];
    for (p, &d) in order.iter().enumerate() {
        present[d] = p as u32;
    }
    // Times of the frames in presentation order, µs.
    let mut frame_times: Vec<f64> = Vec::with_capacity(n);
    let (timing, frame_duration_us) = if timed && n > 0 {
        let t0 = times[order[0]].unwrap_or(0);
        for &d in &order {
            frame_times.push((times[d].unwrap_or(0) - t0) as f64 * 1e6 / scale);
        }
        let span = frame_times.last().copied().unwrap_or(0.0);
        let duration = if n > 1 && span > 0.0 {
            span / (n - 1) as f64
        } else {
            hinted_timing(hints, n)
                .map(|(_, d, _)| d)
                .or(info.frame_rate.map(|r| 1e6 / r))
                .unwrap_or(1e6 / DEFAULT_FRAME_RATE)
        };
        (TimingSource::Container, duration)
    } else {
        let (source, duration, vector) = match hinted_timing(hints, n) {
            Some(h) => h,
            None => match info
                .frame_rate
                .filter(|r| r.is_finite() && *r > 0.0 && *r <= 1000.0)
            {
                Some(rate) => (TimingSource::Stream, 1e6 / rate, None),
                None => {
                    notes.push(VideoNote::DefaultFrameRate);
                    (TimingSource::Default, 1e6 / DEFAULT_FRAME_RATE, None)
                }
            },
        };
        match vector {
            Some(v) => frame_times = v,
            None => frame_times.extend((0..n).map(|p| p as f64 * duration)),
        }
        (source, duration)
    };
    // Integer µs, strictly increasing.
    let mut stamps: Vec<i64> = Vec::with_capacity(n);
    for &t in &frame_times {
        let t = t.round() as i64;
        let t = match stamps.last() {
            Some(&last) if t <= last => last + 1,
            _ => t,
        };
        stamps.push(t);
    }
    let units: Vec<AccessUnit> = pictures
        .iter()
        .enumerate()
        .map(|(d, p)| AccessUnit {
            range: p.range.clone(),
            key: p.key,
            kind: p.kind,
            decode: d as u32,
            present: present[d],
            time_us: stamps[present[d] as usize],
            parameter_sets: p.parameter_sets,
        })
        .collect();
    if let Some(declared) = hints.number_of_frames
        && declared as usize != n
    {
        notes.push(VideoNote::FramesMismatch {
            declared,
            indexed: n,
        });
    }
    let reorder_depth = reorder_depth(&units);
    Ok(Video {
        data,
        index: VideoIndex {
            container,
            codec: info.codec,
            codec_string: info.codec_string,
            profile: info.profile,
            level: info.level,
            coded: info.coded,
            visible: info.visible,
            sample_aspect: info.sample_aspect,
            bit_depth: info.bit_depth,
            chroma_format: info.chroma_format,
            color: info.color,
            description,
            presentation: order.iter().map(|&d| d as u32).collect(),
            units,
            frame_duration_us,
            timing,
            reorder_depth,
            parameter_sets: es.parameter_sets,
            notes,
        },
    })
}

fn index_es(data: &[u8], codec: VideoCodec) -> Result<EsIndex, VideoError> {
    match codec {
        VideoCodec::H264 => h264::index(data),
        VideoCodec::Hevc => hevc::index(data),
        VideoCodec::Mpeg2 => mpeg2::index(data),
    }
}

/// The largest number of units decoded before a unit (since the key it
/// follows, 32 at most) that are presented after it.
fn reorder_depth(units: &[AccessUnit]) -> u32 {
    let mut depth = 0;
    let mut key = 0;
    for (d, u) in units.iter().enumerate() {
        if u.key {
            key = d;
        }
        let from = key.max(d.saturating_sub(32));
        let later = units[from..d]
            .iter()
            .filter(|v| v.present > u.present)
            .count() as u32;
        depth = depth.max(later);
    }
    depth.min(16)
}
