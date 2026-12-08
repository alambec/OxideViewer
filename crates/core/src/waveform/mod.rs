//! DICOM waveforms (PS3.3 C.10.9 Waveform, C.10.10 Waveform Annotation):
//! every storage class of PS3.4 B.5 — ECGs, hemodynamic, electrophysiology,
//! audio, respiratory, EEG/EMG/EOG, body position.
//!
//! [`decode_waveform`] reads a Part 10 file (depth guard first, never a
//! panic) into a [`WaveformDocument`]: one [`MultiplexGroup`] per item of the
//! Waveform Sequence, each with its channels in physical values (`f32`,
//! `NaN` for a padding sample), the annotations of the device, and typed
//! [`WaveformNote`]s for what was read leniently. The physical value is
//! `sample × Channel Sensitivity × Channel Sensitivity Correction Factor +
//! Channel Baseline` in the unit of the Channel Sensitivity Units Sequence
//! (C.10.9.1.4.2 and table C.10-9; defaults 1, 1, 0, as pydicom's
//! `waveform_array`): the baseline is the physical value of sample 0, never
//! multiplied by the correction. Samples are little endian, interleaved
//! channel first (C.10.9.1.7); μ-law and A-law codes are expanded by G.711
//! before the formula ([`g711`]). The document is serialisable for the
//! decoding worker; [`WaveformDocument::take_values`] splits the samples off
//! as one buffer per channel.

mod encode;
pub mod g711;
mod wav;

#[cfg(test)]
mod tests;

use std::borrow::Cow;

use dicom_core::Tag;
use dicom_core::value::PrimitiveValue;
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;
use serde::{Deserialize, Serialize};

pub use crate::seg::Code;
pub use encode::{ChannelToWrite, GroupToWrite, WaveformEncodeError, waveform_elements};
pub use wav::{WavError, to_wav};

/// Most samples (channels × samples, every group) one instance may hold:
/// 64 Mi, beyond a 24-hour Holter of 3 channels at 200 Hz (52 M). Checked on
/// the declared counts before anything is allocated.
pub const MAX_WAVEFORM_SAMPLES: u64 = 64 << 20;

/// Most channels a multiplex group may declare (Number of Waveform Channels
/// is a US).
pub const MAX_CHANNELS: u64 = u16::MAX as u64;

/// What a waveform is for the viewer: an ECG on paper, a sound to play, or
/// stacked channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WaveformKind {
    Ecg,
    Audio,
    Other,
}

/// The waveform storage classes of PS3.4 B.5 (PS3.6 A.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WaveformClass {
    TwelveLeadEcg,
    GeneralEcg,
    AmbulatoryEcg,
    General32BitEcg,
    Hemodynamic,
    CardiacElectrophysiology,
    BasicVoiceAudio,
    GeneralAudio,
    ArterialPulse,
    Respiratory,
    MultichannelRespiratory,
    RoutineScalpEeg,
    Electromyogram,
    Electrooculogram,
    SleepEeg,
    BodyPosition,
}

impl WaveformClass {
    /// Every class with its SOP Class UID.
    pub const ALL: [(WaveformClass, &'static str); 16] = [
        (
            WaveformClass::TwelveLeadEcg,
            "1.2.840.10008.5.1.4.1.1.9.1.1",
        ),
        (WaveformClass::GeneralEcg, "1.2.840.10008.5.1.4.1.1.9.1.2"),
        (
            WaveformClass::AmbulatoryEcg,
            "1.2.840.10008.5.1.4.1.1.9.1.3",
        ),
        (
            WaveformClass::General32BitEcg,
            "1.2.840.10008.5.1.4.1.1.9.1.4",
        ),
        (WaveformClass::Hemodynamic, "1.2.840.10008.5.1.4.1.1.9.2.1"),
        (
            WaveformClass::CardiacElectrophysiology,
            "1.2.840.10008.5.1.4.1.1.9.3.1",
        ),
        (
            WaveformClass::BasicVoiceAudio,
            "1.2.840.10008.5.1.4.1.1.9.4.1",
        ),
        (WaveformClass::GeneralAudio, "1.2.840.10008.5.1.4.1.1.9.4.2"),
        (
            WaveformClass::ArterialPulse,
            "1.2.840.10008.5.1.4.1.1.9.5.1",
        ),
        (WaveformClass::Respiratory, "1.2.840.10008.5.1.4.1.1.9.6.1"),
        (
            WaveformClass::MultichannelRespiratory,
            "1.2.840.10008.5.1.4.1.1.9.6.2",
        ),
        (
            WaveformClass::RoutineScalpEeg,
            "1.2.840.10008.5.1.4.1.1.9.7.1",
        ),
        (
            WaveformClass::Electromyogram,
            "1.2.840.10008.5.1.4.1.1.9.7.2",
        ),
        (
            WaveformClass::Electrooculogram,
            "1.2.840.10008.5.1.4.1.1.9.7.3",
        ),
        (WaveformClass::SleepEeg, "1.2.840.10008.5.1.4.1.1.9.7.4"),
        (WaveformClass::BodyPosition, "1.2.840.10008.5.1.4.1.1.9.8.1"),
    ];

    pub fn from_uid(uid: &str) -> Option<WaveformClass> {
        let uid = uid.trim_end_matches(['\0', ' ']);
        Self::ALL.iter().find(|(_, u)| *u == uid).map(|(c, _)| *c)
    }

    pub fn uid(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(c, _)| *c == self)
            .map_or("", |(_, u)| u)
    }

    /// The kind the class gives on its own (an ECG family class, an audio
    /// class, or the rest).
    pub fn kind(self) -> WaveformKind {
        match self {
            WaveformClass::TwelveLeadEcg
            | WaveformClass::GeneralEcg
            | WaveformClass::AmbulatoryEcg
            | WaveformClass::General32BitEcg => WaveformKind::Ecg,
            WaveformClass::BasicVoiceAudio | WaveformClass::GeneralAudio => WaveformKind::Audio,
            _ => WaveformKind::Other,
        }
    }
}

/// Whether a SOP Class UID is one of the waveform storage classes.
pub fn is_waveform_class(uid: &str) -> bool {
    WaveformClass::from_uid(uid).is_some()
}

/// Waveform Sample Interpretation (5400,1006), table C.10-10.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SampleInterpretation {
    /// Signed 8 bits.
    Sb,
    /// Unsigned 8 bits.
    Ub,
    /// 8-bit μ-law (G.711).
    Mb,
    /// 8-bit A-law (G.711).
    Ab,
    Ss,
    Us,
    Sl,
    Ul,
    Sv,
    Uv,
}

impl SampleInterpretation {
    pub fn parse(value: &str) -> Option<SampleInterpretation> {
        Some(match value.trim_end_matches(['\0', ' ']).trim_start() {
            "SB" => Self::Sb,
            "UB" => Self::Ub,
            "MB" => Self::Mb,
            "AB" => Self::Ab,
            "SS" => Self::Ss,
            "US" => Self::Us,
            "SL" => Self::Sl,
            "UL" => Self::Ul,
            "SV" => Self::Sv,
            "UV" => Self::Uv,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sb => "SB",
            Self::Ub => "UB",
            Self::Mb => "MB",
            Self::Ab => "AB",
            Self::Ss => "SS",
            Self::Us => "US",
            Self::Sl => "SL",
            Self::Ul => "UL",
            Self::Sv => "SV",
            Self::Uv => "UV",
        }
    }

    /// The Waveform Bits Allocated it goes with.
    pub fn bits(self) -> u16 {
        match self {
            Self::Sb | Self::Ub | Self::Mb | Self::Ab => 8,
            Self::Ss | Self::Us => 16,
            Self::Sl | Self::Ul => 32,
            Self::Sv | Self::Uv => 64,
        }
    }

    pub fn bytes(self) -> usize {
        usize::from(self.bits() / 8)
    }

    pub fn is_unsigned(self) -> bool {
        matches!(self, Self::Ub | Self::Us | Self::Ul | Self::Uv)
    }

    /// The linear value of one little-endian sample of [`Self::bytes`]
    /// bytes, G.711 codes expanded.
    fn linear(self, b: &[u8]) -> f64 {
        match self {
            Self::Sb => f64::from(b[0] as i8),
            Self::Ub => f64::from(b[0]),
            Self::Mb => f64::from(g711::MU_LAW[usize::from(b[0])]),
            Self::Ab => f64::from(g711::A_LAW[usize::from(b[0])]),
            Self::Ss => f64::from(i16::from_le_bytes([b[0], b[1]])),
            Self::Us => f64::from(u16::from_le_bytes([b[0], b[1]])),
            Self::Sl => f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            Self::Ul => f64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            Self::Sv => i64::from_le_bytes(eight(b)) as f64,
            Self::Uv => u64::from_le_bytes(eight(b)) as f64,
        }
    }

    /// The sample's bits as an unsigned number (to compare with the padding
    /// value).
    fn bits_of(self, b: &[u8]) -> u64 {
        let mut word = [0u8; 8];
        word[..self.bytes()].copy_from_slice(&b[..self.bytes()]);
        u64::from_le_bytes(word)
    }

    /// The middle of an unsigned range (128, 32 768…), taken as silence and
    /// as the zero of playback.
    fn middle(self) -> u64 {
        if self.is_unsigned() {
            1 << (self.bits() - 1)
        } else {
            0
        }
    }

    /// Half the linear range: what playback divides by to reach [−1, 1]
    /// (32 768 for the G.711 codes, expanded to 16 bits).
    fn half_range(self) -> f64 {
        match self {
            Self::Sb | Self::Ub => 128.0,
            Self::Mb | Self::Ab | Self::Ss | Self::Us => 32768.0,
            Self::Sl | Self::Ul => 2f64.powi(31),
            Self::Sv | Self::Uv => 2f64.powi(63),
        }
    }
}

fn eight(b: &[u8]) -> [u8; 8] {
    [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]
}

impl std::fmt::Display for SampleInterpretation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Waveform Originality (003A,0004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Originality {
    Original,
    Derived,
}

/// Acquisition filters of a channel, in hertz.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Filters {
    /// Filter Low Frequency (003A,0220): the high-pass cut-off.
    pub low_hz: Option<f64>,
    /// Filter High Frequency (003A,0221): the low-pass cut-off.
    pub high_hz: Option<f64>,
    /// Notch Filter Frequency (003A,0222).
    pub notch_hz: Option<f64>,
}

/// One channel of a multiplex group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    /// Channel Label, as given.
    pub label: Option<String>,
    /// First item of the Channel Source Sequence (the lead of an ECG).
    pub source: Option<Code>,
    /// Channel Status values (`OK`, `DISCONNECTED`…).
    pub status: Vec<String>,
    /// Channel Sensitivity Units Sequence; `None` without a sensitivity
    /// (raw values, arbitrary unit).
    pub units: Option<Code>,
    /// Channel Sensitivity, `None` when absent or zero.
    pub sensitivity: Option<f64>,
    /// Channel Sensitivity Correction Factor (1 when absent).
    pub correction: f64,
    /// Channel Baseline, in the sensitivity unit (0 when absent).
    pub baseline: f64,
    /// Time of the first sample after the group's start, in seconds:
    /// Channel Sample Skew ÷ the sampling frequency (else Channel Time
    /// Skew) plus Channel Offset.
    pub offset_s: f64,
    pub filters: Filters,
    /// Physical values, `NaN` for a padding sample (a gap).
    pub values: Vec<f32>,
}

impl Channel {
    /// Millivolts per unit of the channel's values when its unit is a UCUM
    /// voltage (`uV`, `mV`, `V`).
    pub fn millivolts_per_unit(&self) -> Option<f64> {
        self.units.as_ref().and_then(ucum_millivolts)
    }

    /// The gain from a linear sample to a value.
    fn gain(&self) -> f64 {
        self.sensitivity.unwrap_or(1.0) * self.correction
    }
}

/// Millivolts per unit of a UCUM voltage code (`uV`, `mV`, `V`).
pub fn ucum_millivolts(code: &Code) -> Option<f64> {
    if !code.scheme.eq_ignore_ascii_case("UCUM") {
        return None;
    }
    match code.value.as_str() {
        "uV" => Some(1e-3),
        "mV" => Some(1.0),
        "V" => Some(1e3),
        _ => None,
    }
}

/// One item of the Waveform Sequence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultiplexGroup {
    /// Multiplex Group Label.
    pub label: Option<String>,
    pub originality: Option<Originality>,
    /// Multiplex Group Time Offset (ms, 0 when absent): where the group
    /// starts with respect to the other groups.
    pub time_offset_ms: f64,
    /// Trigger Time Offset (ms).
    pub trigger_time_offset_ms: Option<f64>,
    /// Trigger Sample Position (first sample = 1).
    pub trigger_sample_position: Option<u32>,
    pub sampling_hz: f64,
    /// Number of Waveform Samples (per channel).
    pub samples: usize,
    pub interpretation: SampleInterpretation,
    /// A median (representative) beat: a label containing « MEDIAN », or a
    /// DERIVED group of less than 2 s beside a longer ORIGINAL one.
    pub median: bool,
    pub channels: Vec<Channel>,
}

impl MultiplexGroup {
    pub fn duration_s(&self) -> f64 {
        self.samples as f64 / self.sampling_hz
    }

    /// Time of sample `i` (0-based) of channel `channel` from the group's
    /// start, in seconds.
    pub fn time_s(&self, channel: usize, i: usize) -> f64 {
        let offset = self.channels.get(channel).map_or(0.0, |c| c.offset_s);
        offset + i as f64 / self.sampling_hz
    }

    /// The channel's samples in [−1, 1] for playback: the linear sample
    /// taken back from the value (formula inverted) over half its range,
    /// unsigned ones centred on the middle of their range (`UB` on 128),
    /// G.711 codes on their 16-bit expansion; gaps silent.
    pub fn normalized(&self, channel: usize) -> Vec<f32> {
        let Some(c) = self.channels.get(channel) else {
            return Vec::new();
        };
        let gain = c.gain();
        if gain == 0.0 || !gain.is_finite() {
            return vec![0.0; c.values.len()];
        }
        let middle = self.interpretation.middle() as f64;
        let half = self.interpretation.half_range();
        c.values
            .iter()
            .map(|&v| {
                if v.is_nan() {
                    return 0.0;
                }
                let linear = (f64::from(v) - c.baseline) / gain;
                ((linear - middle) / half).clamp(-1.0, 1.0) as f32
            })
            .collect()
    }
}

/// Temporal Range Type (0040,A130), C.39.8.1.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TemporalRangeType {
    Point,
    Multipoint,
    Segment,
    Multisegment,
    Begin,
    End,
    Other(String),
}

impl TemporalRangeType {
    fn parse(value: &str) -> TemporalRangeType {
        match value {
            "POINT" => Self::Point,
            "MULTIPOINT" => Self::Multipoint,
            "SEGMENT" => Self::Segment,
            "MULTISEGMENT" => Self::Multisegment,
            "BEGIN" => Self::Begin,
            "END" => Self::End,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// Where in time an annotation lies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TemporalReference {
    /// Referenced Sample Positions, the first sample being 1.
    SamplePositions(Vec<u32>),
    /// Referenced Time Offsets, seconds after the start of the data.
    TimeOffsets(Vec<f64>),
    /// Referenced DateTime values, as given.
    DateTimes(Vec<String>),
}

/// What an annotation says (C.10.10: mutually exclusive forms).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnnotationContent {
    /// Unformatted Text Value (an interpretation statement of the device).
    Text(String),
    /// A coded name alone.
    Concept(Code),
    /// A coded name and a coded value.
    Coded { name: Code, value: Code },
    /// A coded name and a number with its units (as the file gives them).
    Numeric {
        name: Code,
        value: f64,
        units: Option<Code>,
    },
}

/// An item of the Waveform Annotation Sequence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformAnnotation {
    pub content: AnnotationContent,
    /// Referenced Waveform Channels as (group, channel) pairs, both 1-based
    /// as in the file; channel 0 means every channel of the group.
    pub channels: Vec<(u16, u16)>,
    pub range_type: Option<TemporalRangeType>,
    pub reference: Option<TemporalReference>,
    /// Annotation Group Number.
    pub group_number: Option<u32>,
}

impl WaveformAnnotation {
    /// A whole-recording annotation: on all the channels of its groups,
    /// with no Temporal Range Type (a measurement of the device or its
    /// text, C.10.10.1.1). The others are marks on the tracing.
    pub fn is_global(&self) -> bool {
        !self.channels.is_empty()
            && self.channels.iter().all(|&(_, c)| c == 0)
            && self.range_type.is_none()
    }
}

/// A part of the file that was read leniently, or not used. Group and
/// channel indices are 0-based.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WaveformNote {
    /// A SOP class that is not a waveform storage class, read for its
    /// Waveform Sequence.
    UnknownClass(String),
    /// Waveform Padding Value 0, or the middle of an unsigned range, which
    /// real samples take: not used as a gap.
    PaddingIgnored { group: usize, value: u64 },
    /// A Waveform Padding Value shorter than one sample: not used.
    PaddingUnreadable { group: usize },
    /// No Channel Definition Sequence: the channels have no label, no
    /// unit, raw values.
    NoChannelDefinitions { group: usize },
    /// A Channel Definition Sequence whose item count is not the number of
    /// channels: the channels without a definition have raw values, extra
    /// definitions are ignored.
    ChannelDefinitionCount {
        group: usize,
        defined: usize,
        channels: usize,
    },
    /// A channel without sensitivity: raw values, arbitrary unit.
    Uncalibrated { group: usize, channel: usize },
    /// Units in another coding scheme than UCUM.
    UnitNotUcum { group: usize, channel: usize },
    /// A channel of an ECG whose unit is not a UCUM voltage: it cannot be
    /// drawn in millimetres per millivolt.
    NotVoltage { group: usize, channel: usize },
    /// More Waveform Data than channels × samples: the rest is ignored.
    ExcessData { group: usize, bytes: u64 },
    /// Annotations with neither text nor code: ignored.
    EmptyAnnotations(usize),
}

/// A decoded waveform instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformDocument {
    pub sop_uid: String,
    pub sop_class: String,
    pub class: Option<WaveformClass>,
    pub series_uid: String,
    pub modality: String,
    pub kind: WaveformKind,
    /// Patient's Name as stored (`^`-separated), and Patient ID.
    pub patient_name: Option<String>,
    pub patient_id: Option<String>,
    pub instance_number: Option<i32>,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub acquisition_datetime: Option<String>,
    pub content_date: Option<String>,
    pub content_time: Option<String>,
    /// Waveform Data Display Scale (mm/s).
    pub display_scale_mm_s: Option<f64>,
    pub groups: Vec<MultiplexGroup>,
    pub annotations: Vec<WaveformAnnotation>,
    /// Acquisition Context Sequence: concept name, value as text.
    pub acquisition: Vec<(String, String)>,
    pub notes: Vec<WaveformNote>,
}

impl WaveformDocument {
    /// The group shown first: the first that is not a median beat, else
    /// the first.
    pub fn display_group(&self) -> Option<usize> {
        self.groups
            .iter()
            .position(|g| !g.median)
            .or((!self.groups.is_empty()).then_some(0))
    }

    /// The samples of every channel, group by group, leaving the channels
    /// empty: to send the document as JSON and its samples as buffers.
    pub fn take_values(&mut self) -> Vec<Vec<f32>> {
        self.groups
            .iter_mut()
            .flat_map(|g| g.channels.iter_mut())
            .map(|c| std::mem::take(&mut c.values))
            .collect()
    }

    /// Gives back what [`Self::take_values`] took; `false` (nothing
    /// changed) when the channel count differs.
    pub fn restore_values(&mut self, values: Vec<Vec<f32>>) -> bool {
        let count: usize = self.groups.iter().map(|g| g.channels.len()).sum();
        if count != values.len() {
            return false;
        }
        let channels = self.groups.iter_mut().flat_map(|g| g.channels.iter_mut());
        for (c, v) in channels.zip(values) {
            c.values = v;
        }
        true
    }
}

/// An attribute of a multiplex group without which it cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GroupAttribute {
    NumberOfWaveformChannels,
    NumberOfWaveformSamples,
    SamplingFrequency,
    WaveformBitsAllocated,
    WaveformSampleInterpretation,
    WaveformData,
}

impl std::fmt::Display for GroupAttribute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Why a waveform instance cannot be read. Groups are 0-based, said
/// 1-based.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum WaveformError {
    #[error("fichier DICOM illisible : {0}")]
    Parse(String),
    #[error("aucune courbe dans cette instance (classe {0})")]
    NoWaveform(String),
    #[error("courbe {} : {attribute} absent ou invalide", .group + 1)]
    Attribute {
        group: usize,
        attribute: GroupAttribute,
    },
    #[error("courbe {} : interprétation des échantillons inconnue « {value} »", .group + 1)]
    UnknownInterpretation { group: usize, value: String },
    #[error("courbe {} : échantillons {interpretation} sur {bits} bits", .group + 1)]
    BitsMismatch {
        group: usize,
        interpretation: SampleInterpretation,
        bits: u64,
    },
    #[error("{samples} échantillons, plus que les {max} admis")]
    TooManySamples { samples: u64, max: u64 },
    #[error("courbe {} : {actual} octets de données pour {expected} attendus", .group + 1)]
    DataTooShort {
        group: usize,
        expected: u64,
        actual: u64,
    },
}

/// Reads a waveform instance (Part 10 file, with or without preamble),
/// never panicking.
pub fn decode_waveform(part10: &[u8]) -> Result<WaveformDocument, WaveformError> {
    let body = match part10.get(128..132) {
        Some(b"DICM") => &part10[128..],
        _ => part10,
    };
    crate::depth::check_part10_depth(body, crate::depth::MAX_SEQUENCE_DEPTH)
        .map_err(|e| WaveformError::Parse(e.to_string()))?;
    let obj = dicom_object::from_reader(body).map_err(|e| WaveformError::Parse(e.to_string()))?;
    decode_waveform_object(&obj)
}

/// Reads the waveform of a data set already parsed.
pub fn decode_waveform_object(obj: &InMemDicomObject) -> Result<WaveformDocument, WaveformError> {
    let sop_class = text(obj, tags::SOP_CLASS_UID).unwrap_or_default();
    let class = WaveformClass::from_uid(&sop_class);
    let items = items(obj, tags::WAVEFORM_SEQUENCE);
    if items.is_empty() {
        return Err(WaveformError::NoWaveform(sop_class));
    }
    let mut notes = Vec::new();
    if class.is_none() {
        notes.push(WaveformNote::UnknownClass(sop_class.clone()));
    }
    // The budget on the declared counts, before any group allocates.
    let mut total: u64 = 0;
    for item in items {
        let channels = uint(item, tags::NUMBER_OF_WAVEFORM_CHANNELS).unwrap_or(0);
        let samples = uint(item, tags::NUMBER_OF_WAVEFORM_SAMPLES).unwrap_or(0);
        total = channels
            .checked_mul(samples)
            .and_then(|n| total.checked_add(n))
            .unwrap_or(u64::MAX);
    }
    if total > MAX_WAVEFORM_SAMPLES {
        return Err(WaveformError::TooManySamples {
            samples: total,
            max: MAX_WAVEFORM_SAMPLES,
        });
    }
    let mut groups = items
        .iter()
        .enumerate()
        .map(|(i, item)| read_group(i, item, &mut notes))
        .collect::<Result<Vec<_>, _>>()?;
    mark_medians(&mut groups);
    let (annotations, empty) = read_annotations(obj);
    if empty > 0 {
        notes.push(WaveformNote::EmptyAnnotations(empty));
    }
    let mut doc = WaveformDocument {
        sop_uid: text(obj, tags::SOP_INSTANCE_UID).unwrap_or_default(),
        sop_class,
        class,
        series_uid: text(obj, tags::SERIES_INSTANCE_UID).unwrap_or_default(),
        modality: text(obj, tags::MODALITY).unwrap_or_default(),
        kind: WaveformKind::Other,
        patient_name: text(obj, tags::PATIENT_NAME),
        patient_id: text(obj, tags::PATIENT_ID),
        instance_number: float(obj, tags::INSTANCE_NUMBER)
            .filter(|v| v.fract() == 0.0 && v.abs() < f64::from(i32::MAX))
            .map(|v| v as i32),
        manufacturer: text(obj, tags::MANUFACTURER),
        model: text(obj, tags::MANUFACTURER_MODEL_NAME),
        acquisition_datetime: text(obj, tags::ACQUISITION_DATE_TIME),
        content_date: text(obj, tags::CONTENT_DATE),
        content_time: text(obj, tags::CONTENT_TIME),
        display_scale_mm_s: float(obj, tags::WAVEFORM_DATA_DISPLAY_SCALE),
        groups,
        annotations,
        acquisition: read_acquisition(obj),
        notes,
    };
    doc.kind = kind_of(&doc);
    if doc.kind == WaveformKind::Ecg {
        for (g, group) in doc.groups.iter().enumerate() {
            for (c, channel) in group.channels.iter().enumerate() {
                if channel.units.is_some() && channel.millivolts_per_unit().is_none() {
                    doc.notes.push(WaveformNote::NotVoltage {
                        group: g,
                        channel: c,
                    });
                }
            }
        }
    }
    Ok(doc)
}

/// The kind of a document: an ECG by its class, or by at least 8 CID 3001
/// leads in its displayed group (a GE MACLB writes a 12-lead ECG under the
/// hemodynamic class); else the class decides.
fn kind_of(doc: &WaveformDocument) -> WaveformKind {
    let class = doc.class.map_or(WaveformKind::Other, WaveformClass::kind);
    if class == WaveformKind::Ecg {
        return class;
    }
    let leads = doc
        .display_group()
        .and_then(|g| doc.groups.get(g))
        .map_or(0, |g| {
            g.channels
                .iter()
                .filter(|c| c.source.as_ref().is_some_and(is_ecg_lead))
                .count()
        });
    if leads >= 8 { WaveformKind::Ecg } else { class }
}

/// The `n` of the MDC lead codes `2:n` of CID 3001 (PS3.16, the 105 codes
/// of version 20130613); SCP-ECG `5.6.3-9-n` (PS3.16-2007) numbers them the
/// same way.
const CID3001_LEADS: [u16; 105] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71,
    72, 73, 74, 75, 76, 77, 78, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95, 96, 97, 98, 99, 100, 101,
    102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 112, 113, 114, 121, 122, 123, 124, 125, 126,
    127, 128, 129, 130, 131, 132, 133, 134, 147, 148, 149, 150, 151,
];

/// Whether a code is an ECG lead of CID 3001: MDC `2:n`, or the retired
/// SCP-ECG `5.6.3-9-n` real devices still write.
pub fn is_ecg_lead(code: &Code) -> bool {
    let number = match code.scheme.trim() {
        "MDC" => code.value.strip_prefix("2:"),
        "SCPECG" => code.value.strip_prefix("5.6.3-9-"),
        _ => None,
    };
    number
        .and_then(|n| n.parse::<u16>().ok())
        .is_some_and(|n| CID3001_LEADS.binary_search(&n).is_ok())
}

fn mark_medians(groups: &mut [MultiplexGroup]) {
    let flags: Vec<bool> = groups
        .iter()
        .map(|g| {
            let labelled = g
                .label
                .as_deref()
                .is_some_and(|l| l.to_ascii_uppercase().contains("MEDIAN"));
            let duration = g.duration_s();
            let short_derived = g.originality == Some(Originality::Derived)
                && duration < 2.0
                && groups.iter().any(|o| {
                    o.originality == Some(Originality::Original) && o.duration_s() > duration
                });
            labelled || short_derived
        })
        .collect();
    for (g, median) in groups.iter_mut().zip(flags) {
        g.median = median;
    }
}

fn read_group(
    index: usize,
    item: &InMemDicomObject,
    notes: &mut Vec<WaveformNote>,
) -> Result<MultiplexGroup, WaveformError> {
    let missing = |attribute| WaveformError::Attribute {
        group: index,
        attribute,
    };
    let channels = uint(item, tags::NUMBER_OF_WAVEFORM_CHANNELS)
        .filter(|n| *n <= MAX_CHANNELS)
        .ok_or(missing(GroupAttribute::NumberOfWaveformChannels))? as usize;
    let samples = uint(item, tags::NUMBER_OF_WAVEFORM_SAMPLES)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(missing(GroupAttribute::NumberOfWaveformSamples))?;
    let sampling_hz = float(item, tags::SAMPLING_FREQUENCY)
        .filter(|f| *f > 0.0)
        .ok_or(missing(GroupAttribute::SamplingFrequency))?;
    let bits = uint(item, tags::WAVEFORM_BITS_ALLOCATED)
        .ok_or(missing(GroupAttribute::WaveformBitsAllocated))?;
    let value = text(item, tags::WAVEFORM_SAMPLE_INTERPRETATION)
        .ok_or(missing(GroupAttribute::WaveformSampleInterpretation))?;
    let interpretation =
        SampleInterpretation::parse(&value).ok_or(WaveformError::UnknownInterpretation {
            group: index,
            value,
        })?;
    if bits != u64::from(interpretation.bits()) {
        return Err(WaveformError::BitsMismatch {
            group: index,
            interpretation,
            bits,
        });
    }
    let data = item
        .get(tags::WAVEFORM_DATA)
        .and_then(le_bytes)
        .ok_or(missing(GroupAttribute::WaveformData))?;
    let size = interpretation.bytes();
    // Within the sample budget: no overflow.
    let expected = channels * samples * size;
    if data.len() < expected {
        return Err(WaveformError::DataTooShort {
            group: index,
            expected: expected as u64,
            actual: data.len() as u64,
        });
    }
    // An odd count of 8-bit samples is padded to an even length.
    let excess = data.len() - expected;
    if excess > expected % 2 {
        notes.push(WaveformNote::ExcessData {
            group: index,
            bytes: excess as u64,
        });
    }
    let padding = match item.get(tags::WAVEFORM_PADDING_VALUE).and_then(le_bytes) {
        None => None,
        Some(p) if p.len() < size => {
            notes.push(WaveformNote::PaddingUnreadable { group: index });
            None
        }
        Some(p) => {
            let value = interpretation.bits_of(&p);
            if value == 0 || (interpretation.is_unsigned() && value == interpretation.middle()) {
                notes.push(WaveformNote::PaddingIgnored {
                    group: index,
                    value,
                });
                None
            } else {
                Some(value)
            }
        }
    };
    let definitions = items(item, tags::CHANNEL_DEFINITION_SEQUENCE);
    if definitions.is_empty() {
        if channels > 0 {
            notes.push(WaveformNote::NoChannelDefinitions { group: index });
        }
    } else if definitions.len() != channels {
        notes.push(WaveformNote::ChannelDefinitionCount {
            group: index,
            defined: definitions.len(),
            channels,
        });
    }
    let mut out: Vec<Channel> = (0..channels)
        .map(|c| {
            let channel = definitions
                .get(c)
                .map_or_else(undefined_channel, |d| read_channel(d, sampling_hz));
            if let Some(units) = &channel.units
                && !units.scheme.eq_ignore_ascii_case("UCUM")
            {
                notes.push(WaveformNote::UnitNotUcum {
                    group: index,
                    channel: c,
                });
            }
            if c < definitions.len() && channel.sensitivity.is_none() {
                notes.push(WaveformNote::Uncalibrated {
                    group: index,
                    channel: c,
                });
            }
            channel
        })
        .collect();
    let gains: Vec<(f64, f64)> = out.iter().map(|c| (c.gain(), c.baseline)).collect();
    for c in &mut out {
        c.values.reserve_exact(samples);
    }
    if channels > 0 {
        for frame in data[..expected].chunks_exact(channels * size) {
            for ((c, sample), &(gain, baseline)) in
                out.iter_mut().zip(frame.chunks_exact(size)).zip(&gains)
            {
                let value = if padding.is_some_and(|p| p == interpretation.bits_of(sample)) {
                    f32::NAN
                } else {
                    (interpretation.linear(sample) * gain + baseline) as f32
                };
                c.values.push(value);
            }
        }
    }
    Ok(MultiplexGroup {
        label: text(item, tags::MULTIPLEX_GROUP_LABEL),
        originality: match text(item, tags::WAVEFORM_ORIGINALITY).as_deref() {
            Some("ORIGINAL") => Some(Originality::Original),
            Some("DERIVED") => Some(Originality::Derived),
            _ => None,
        },
        time_offset_ms: float(item, tags::MULTIPLEX_GROUP_TIME_OFFSET).unwrap_or(0.0),
        trigger_time_offset_ms: float(item, tags::TRIGGER_TIME_OFFSET),
        trigger_sample_position: uint(item, tags::TRIGGER_SAMPLE_POSITION)
            .and_then(|n| u32::try_from(n).ok()),
        sampling_hz,
        samples,
        interpretation,
        median: false,
        channels: out,
    })
}

fn undefined_channel() -> Channel {
    Channel {
        label: None,
        source: None,
        status: Vec::new(),
        units: None,
        sensitivity: None,
        correction: 1.0,
        baseline: 0.0,
        offset_s: 0.0,
        filters: Filters::default(),
        values: Vec::new(),
    }
}

fn read_channel(def: &InMemDicomObject, sampling_hz: f64) -> Channel {
    let sensitivity = float(def, tags::CHANNEL_SENSITIVITY).filter(|s| *s != 0.0);
    let skew = float(def, tags::CHANNEL_SAMPLE_SKEW)
        .map(|n| n / sampling_hz)
        .or_else(|| float(def, tags::CHANNEL_TIME_SKEW))
        .unwrap_or(0.0);
    let offset = float(def, tags::CHANNEL_OFFSET).unwrap_or(0.0);
    Channel {
        label: text(def, tags::CHANNEL_LABEL),
        source: first_code(def, tags::CHANNEL_SOURCE_SEQUENCE),
        status: texts(def, tags::CHANNEL_STATUS),
        units: sensitivity.and(first_code(def, tags::CHANNEL_SENSITIVITY_UNITS_SEQUENCE)),
        sensitivity,
        correction: float(def, tags::CHANNEL_SENSITIVITY_CORRECTION_FACTOR).unwrap_or(1.0),
        baseline: float(def, tags::CHANNEL_BASELINE).unwrap_or(0.0),
        offset_s: Some(skew + offset).filter(|v| v.is_finite()).unwrap_or(0.0),
        filters: Filters {
            low_hz: float(def, tags::FILTER_LOW_FREQUENCY),
            high_hz: float(def, tags::FILTER_HIGH_FREQUENCY),
            notch_hz: float(def, tags::NOTCH_FILTER_FREQUENCY),
        },
        values: Vec::new(),
    }
}

/// The annotations, and how many items were empty.
fn read_annotations(obj: &InMemDicomObject) -> (Vec<WaveformAnnotation>, usize) {
    let mut empty = 0;
    let mut out = Vec::new();
    for a in items(obj, tags::WAVEFORM_ANNOTATION_SEQUENCE) {
        let name = first_code(a, tags::CONCEPT_NAME_CODE_SEQUENCE);
        let content = match (name, text(a, tags::UNFORMATTED_TEXT_VALUE)) {
            (Some(name), _) => {
                if let Some(value) = float(a, tags::NUMERIC_VALUE) {
                    AnnotationContent::Numeric {
                        name,
                        value,
                        units: first_code(a, tags::MEASUREMENT_UNITS_CODE_SEQUENCE),
                    }
                } else if let Some(value) = first_code(a, tags::CONCEPT_CODE_SEQUENCE) {
                    AnnotationContent::Coded { name, value }
                } else {
                    AnnotationContent::Concept(name)
                }
            }
            (None, Some(text)) => AnnotationContent::Text(text),
            (None, None) => {
                empty += 1;
                continue;
            }
        };
        let channels = a
            .get(tags::REFERENCED_WAVEFORM_CHANNELS)
            .and_then(|e| e.to_multi_int::<u16>().ok())
            .unwrap_or_default()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[a, b]| (a, b))
            .collect();
        let reference = if let Some(p) = a
            .get(tags::REFERENCED_SAMPLE_POSITIONS)
            .and_then(|e| e.to_multi_int::<u32>().ok())
            .filter(|p| !p.is_empty())
        {
            Some(TemporalReference::SamplePositions(p))
        } else if let Some(t) = a
            .get(tags::REFERENCED_TIME_OFFSETS)
            .and_then(|e| e.to_multi_float64().ok())
            .filter(|t| !t.is_empty())
        {
            Some(TemporalReference::TimeOffsets(t))
        } else {
            Some(texts(a, tags::REFERENCED_DATE_TIME))
                .filter(|d| !d.is_empty())
                .map(TemporalReference::DateTimes)
        };
        out.push(WaveformAnnotation {
            content,
            channels,
            range_type: text(a, tags::TEMPORAL_RANGE_TYPE).map(|t| TemporalRangeType::parse(&t)),
            reference,
            group_number: uint(a, tags::ANNOTATION_GROUP_NUMBER)
                .and_then(|n| u32::try_from(n).ok()),
        });
    }
    (out, empty)
}

fn read_acquisition(obj: &InMemDicomObject) -> Vec<(String, String)> {
    items(obj, tags::ACQUISITION_CONTEXT_SEQUENCE)
        .iter()
        .filter_map(|item| {
            let name = first_code(item, tags::CONCEPT_NAME_CODE_SEQUENCE)
                .map(|c| c.meaning)
                .unwrap_or_default();
            let value = first_code(item, tags::CONCEPT_CODE_SEQUENCE)
                .map(|c| c.meaning)
                .or_else(|| {
                    let n = text(item, tags::NUMERIC_VALUE)?;
                    let units = first_code(item, tags::MEASUREMENT_UNITS_CODE_SEQUENCE);
                    Some(match units {
                        Some(u) => format!("{n} {}", u.value),
                        None => n,
                    })
                })
                .or_else(|| {
                    [
                        tags::TEXT_VALUE,
                        tags::DATE_TIME,
                        tags::DATE,
                        tags::TIME,
                        tags::PERSON_NAME,
                    ]
                    .into_iter()
                    .find_map(|t| text(item, t))
                })
                .unwrap_or_default();
            (!name.is_empty() || !value.is_empty()).then_some((name, value))
        })
        .collect()
}

// `get`, not `element`: a missing element's error captures a backtrace.
fn text(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    let value = obj.get(tag)?.to_str().ok()?;
    let value = value.trim_end_matches(['\0', ' ']).trim_start();
    Some(value.to_owned()).filter(|v| !v.is_empty())
}

fn texts(obj: &InMemDicomObject, tag: Tag) -> Vec<String> {
    text(obj, tag)
        .map(|v| {
            v.split('\\')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
    obj.get(tag).and_then(|e| e.items()).unwrap_or(&[])
}

/// The first value of a numeric element (binary or decimal string).
fn float(obj: &InMemDicomObject, tag: Tag) -> Option<f64> {
    let element = obj.get(tag)?;
    element
        .to_multi_float64()
        .ok()
        .and_then(|v| v.first().copied())
        .or_else(|| text(obj, tag)?.split('\\').next()?.trim().parse().ok())
        .filter(|v| v.is_finite())
}

/// The first value of an element as a non-negative integer.
fn uint(obj: &InMemDicomObject, tag: Tag) -> Option<u64> {
    float(obj, tag)
        .filter(|v| v.fract() == 0.0 && *v >= 0.0 && *v < 2f64.powi(53))
        .map(|v| v as u64)
}

fn first_code(obj: &InMemDicomObject, tag: Tag) -> Option<Code> {
    let item = items(obj, tag).first()?;
    let value = text(item, tags::CODE_VALUE)
        .or_else(|| text(item, tags::LONG_CODE_VALUE))
        .or_else(|| text(item, tags::URN_CODE_VALUE))
        .unwrap_or_default();
    let meaning = text(item, tags::CODE_MEANING).unwrap_or_default();
    if value.is_empty() && meaning.is_empty() {
        return None;
    }
    Some(Code {
        value,
        scheme: text(item, tags::CODING_SCHEME_DESIGNATOR).unwrap_or_default(),
        meaning,
    })
}

/// An OB/OW (or, in implicit VR, any binary) value as its little-endian
/// bytes.
fn le_bytes(element: &dicom_object::mem::InMemElement) -> Option<Cow<'_, [u8]>> {
    fn flat<T: Copy, const N: usize>(values: &[T], f: fn(T) -> [u8; N]) -> Cow<'static, [u8]> {
        Cow::Owned(values.iter().flat_map(|v| f(*v)).collect())
    }
    Some(match element.value().primitive()? {
        PrimitiveValue::U8(v) => Cow::Borrowed(&v[..]),
        PrimitiveValue::U16(v) => flat(v, u16::to_le_bytes),
        PrimitiveValue::I16(v) => flat(v, i16::to_le_bytes),
        PrimitiveValue::U32(v) => flat(v, u32::to_le_bytes),
        PrimitiveValue::I32(v) => flat(v, i32::to_le_bytes),
        PrimitiveValue::U64(v) => flat(v, u64::to_le_bytes),
        PrimitiveValue::I64(v) => flat(v, i64::to_le_bytes),
        PrimitiveValue::F32(v) => flat(v, f32::to_le_bytes),
        PrimitiveValue::F64(v) => flat(v, f64::to_le_bytes),
        PrimitiveValue::Empty => Cow::Borrowed(&[][..]),
        _ => return None,
    })
}
