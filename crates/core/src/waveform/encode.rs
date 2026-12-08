//! Writes the Waveform (C.10.9) and Waveform Annotation (C.10.10) modules
//! of an instance, for the seed and the tests: the reader's counterpart, as
//! `encode_rtstruct` is for structure sets. The caller adds the patient,
//! study, series and SOP attributes.

use dicom_core::value::DataSetSequence;
use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;
use dicom_object::mem::InMemElement;

use super::{
    AnnotationContent, Code, Filters, Originality, SampleInterpretation, TemporalRangeType,
    TemporalReference, WaveformAnnotation,
};

/// A channel to write: its definition and its stored samples (the linear
/// sample, or the G.711 code for `MB`/`AB`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChannelToWrite {
    pub label: Option<String>,
    pub source: Option<Code>,
    /// Channel Sensitivity with its units; `None` for arbitrary units.
    pub sensitivity: Option<(f64, Code)>,
    pub correction: Option<f64>,
    pub baseline: Option<f64>,
    /// Channel Sample Skew (always written, 0 by default: one of the two
    /// skews is required).
    pub sample_skew: f64,
    pub filters: Filters,
    pub samples: Vec<i64>,
}

/// A multiplex group to write.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupToWrite {
    pub label: Option<String>,
    pub originality: Originality,
    pub sampling_hz: f64,
    pub interpretation: SampleInterpretation,
    pub time_offset_ms: Option<f64>,
    pub channels: Vec<ChannelToWrite>,
}

/// Why a waveform cannot be written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WaveformEncodeError {
    #[error("courbe {} : aucun canal", .0 + 1)]
    NoChannels(usize),
    #[error("courbe {} : canaux de longueurs différentes", .0 + 1)]
    UnevenChannels(usize),
    #[error("courbe {} : échantillon {value} hors de la plage {interpretation}", .group + 1)]
    OutOfRange {
        group: usize,
        interpretation: SampleInterpretation,
        value: i64,
    },
}

fn text(tag: Tag, vr: VR, value: &str) -> InMemElement {
    DataElement::new(tag, vr, PrimitiveValue::from(value))
}

fn decimal(tag: Tag, value: f64) -> InMemElement {
    text(tag, VR::DS, &format_ds(value))
}

/// A decimal string of at most 16 characters (VR DS).
fn format_ds(value: f64) -> String {
    let plain = format!("{value}");
    if plain.len() <= 16 {
        return plain;
    }
    let mut precision = 15;
    loop {
        let s = format!("{value:.precision$e}");
        if s.len() <= 16 || precision == 0 {
            return s;
        }
        precision -= 1;
    }
}

fn sequence(tag: Tag, items: Vec<InMemDicomObject>) -> InMemElement {
    DataElement::new(tag, VR::SQ, DataSetSequence::from(items))
}

fn code_item(code: &Code) -> InMemDicomObject {
    InMemDicomObject::from_element_iter([
        text(tags::CODE_VALUE, VR::SH, &code.value),
        text(tags::CODING_SCHEME_DESIGNATOR, VR::SH, &code.scheme),
        text(tags::CODE_MEANING, VR::LO, &code.meaning),
    ])
}

fn code_sequence(tag: Tag, code: &Code) -> InMemElement {
    sequence(tag, vec![code_item(code)])
}

/// The bounds of a stored sample of `interpretation` (G.711 codes 0–255).
fn bounds(interpretation: SampleInterpretation) -> (i64, i64) {
    use SampleInterpretation::*;
    match interpretation {
        Sb => (i64::from(i8::MIN), i64::from(i8::MAX)),
        Ub | Mb | Ab => (0, 255),
        Ss => (i64::from(i16::MIN), i64::from(i16::MAX)),
        Us => (0, i64::from(u16::MAX)),
        Sl => (i64::from(i32::MIN), i64::from(i32::MAX)),
        Ul => (0, i64::from(u32::MAX)),
        Sv => (i64::MIN, i64::MAX),
        Uv => (0, i64::MAX),
    }
}

fn group_item(index: usize, group: &GroupToWrite) -> Result<InMemDicomObject, WaveformEncodeError> {
    let channels = &group.channels;
    let Some(first) = channels.first() else {
        return Err(WaveformEncodeError::NoChannels(index));
    };
    let samples = first.samples.len();
    if channels.iter().any(|c| c.samples.len() != samples) {
        return Err(WaveformEncodeError::UnevenChannels(index));
    }
    let interpretation = group.interpretation;
    let (low, high) = bounds(interpretation);
    let size = interpretation.bytes();
    let mut data = Vec::with_capacity(samples * channels.len() * size);
    for i in 0..samples {
        for c in channels {
            let value = c.samples[i];
            if value < low || value > high {
                return Err(WaveformEncodeError::OutOfRange {
                    group: index,
                    interpretation,
                    value,
                });
            }
            data.extend_from_slice(&value.to_le_bytes()[..size]);
        }
    }
    let bits = interpretation.bits();
    let data_element = if bits == 8 {
        if data.len() % 2 == 1 {
            data.push(0);
        }
        DataElement::new(tags::WAVEFORM_DATA, VR::OB, PrimitiveValue::from(data))
    } else {
        let words: Vec<u16> = data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&w| u16::from_le_bytes(w))
            .collect();
        DataElement::new(
            tags::WAVEFORM_DATA,
            VR::OW,
            PrimitiveValue::U16(words.into()),
        )
    };
    let definitions = channels
        .iter()
        .map(|c| {
            let mut item = InMemDicomObject::new_empty();
            if let Some(label) = &c.label {
                item.put(text(tags::CHANNEL_LABEL, VR::SH, label));
            }
            if let Some(source) = &c.source {
                item.put(code_sequence(tags::CHANNEL_SOURCE_SEQUENCE, source));
            }
            if let Some((sensitivity, units)) = &c.sensitivity {
                item.put(decimal(tags::CHANNEL_SENSITIVITY, *sensitivity));
                item.put(code_sequence(
                    tags::CHANNEL_SENSITIVITY_UNITS_SEQUENCE,
                    units,
                ));
                item.put(decimal(
                    tags::CHANNEL_SENSITIVITY_CORRECTION_FACTOR,
                    c.correction.unwrap_or(1.0),
                ));
                item.put(decimal(tags::CHANNEL_BASELINE, c.baseline.unwrap_or(0.0)));
            }
            item.put(decimal(tags::CHANNEL_SAMPLE_SKEW, c.sample_skew));
            item.put(DataElement::new(
                tags::WAVEFORM_BITS_STORED,
                VR::US,
                PrimitiveValue::from(bits),
            ));
            for (tag, value) in [
                (tags::FILTER_LOW_FREQUENCY, c.filters.low_hz),
                (tags::FILTER_HIGH_FREQUENCY, c.filters.high_hz),
                (tags::NOTCH_FILTER_FREQUENCY, c.filters.notch_hz),
            ] {
                if let Some(v) = value {
                    item.put(decimal(tag, v));
                }
            }
            item
        })
        .collect();
    let mut item = InMemDicomObject::from_element_iter([
        text(
            tags::WAVEFORM_ORIGINALITY,
            VR::CS,
            match group.originality {
                Originality::Original => "ORIGINAL",
                Originality::Derived => "DERIVED",
            },
        ),
        DataElement::new(
            tags::NUMBER_OF_WAVEFORM_CHANNELS,
            VR::US,
            PrimitiveValue::from(channels.len() as u16),
        ),
        DataElement::new(
            tags::NUMBER_OF_WAVEFORM_SAMPLES,
            VR::UL,
            PrimitiveValue::from(samples as u32),
        ),
        decimal(tags::SAMPLING_FREQUENCY, group.sampling_hz),
        sequence(tags::CHANNEL_DEFINITION_SEQUENCE, definitions),
        DataElement::new(
            tags::WAVEFORM_BITS_ALLOCATED,
            VR::US,
            PrimitiveValue::from(bits),
        ),
        text(
            tags::WAVEFORM_SAMPLE_INTERPRETATION,
            VR::CS,
            interpretation.as_str(),
        ),
        data_element,
    ]);
    if let Some(label) = &group.label {
        item.put(text(tags::MULTIPLEX_GROUP_LABEL, VR::SH, label));
    }
    if let Some(offset) = group.time_offset_ms {
        item.put(decimal(tags::MULTIPLEX_GROUP_TIME_OFFSET, offset));
    }
    Ok(item)
}

impl TemporalRangeType {
    /// The Defined Term (C.39.8.1).
    pub fn as_str(&self) -> &str {
        match self {
            Self::Point => "POINT",
            Self::Multipoint => "MULTIPOINT",
            Self::Segment => "SEGMENT",
            Self::Multisegment => "MULTISEGMENT",
            Self::Begin => "BEGIN",
            Self::End => "END",
            Self::Other(other) => other,
        }
    }
}

fn annotation_item(a: &WaveformAnnotation) -> InMemDicomObject {
    let mut item = InMemDicomObject::new_empty();
    match &a.content {
        AnnotationContent::Text(t) => item.put(text(tags::UNFORMATTED_TEXT_VALUE, VR::ST, t)),
        AnnotationContent::Concept(name) => {
            item.put(code_sequence(tags::CONCEPT_NAME_CODE_SEQUENCE, name))
        }
        AnnotationContent::Coded { name, value } => {
            item.put(code_sequence(tags::CONCEPT_NAME_CODE_SEQUENCE, name));
            item.put(code_sequence(tags::CONCEPT_CODE_SEQUENCE, value))
        }
        AnnotationContent::Numeric { name, value, units } => {
            item.put(code_sequence(tags::CONCEPT_NAME_CODE_SEQUENCE, name));
            item.put(decimal(tags::NUMERIC_VALUE, *value));
            match units {
                Some(u) => item.put(code_sequence(tags::MEASUREMENT_UNITS_CODE_SEQUENCE, u)),
                None => None,
            }
        }
    };
    let pairs: Vec<u16> = a.channels.iter().flat_map(|&(g, c)| [g, c]).collect();
    item.put(DataElement::new(
        tags::REFERENCED_WAVEFORM_CHANNELS,
        VR::US,
        PrimitiveValue::U16(pairs.into()),
    ));
    if let Some(range) = &a.range_type {
        item.put(text(tags::TEMPORAL_RANGE_TYPE, VR::CS, range.as_str()));
    }
    match &a.reference {
        Some(TemporalReference::SamplePositions(p)) => item.put(DataElement::new(
            tags::REFERENCED_SAMPLE_POSITIONS,
            VR::UL,
            PrimitiveValue::U32(p.clone().into()),
        )),
        Some(TemporalReference::TimeOffsets(t)) => {
            let strings: Vec<String> = t.iter().map(|v| format_ds(*v)).collect();
            item.put(text(
                tags::REFERENCED_TIME_OFFSETS,
                VR::DS,
                &strings.join("\\"),
            ))
        }
        Some(TemporalReference::DateTimes(d)) => {
            item.put(text(tags::REFERENCED_DATE_TIME, VR::DT, &d.join("\\")))
        }
        None => None,
    };
    if let Some(n) = a.group_number {
        item.put(DataElement::new(
            tags::ANNOTATION_GROUP_NUMBER,
            VR::US,
            PrimitiveValue::from(n.min(u32::from(u16::MAX)) as u16),
        ));
    }
    item
}

/// The Waveform Sequence and, if any, the Waveform Annotation Sequence, to
/// put in an instance.
pub fn waveform_elements(
    groups: &[GroupToWrite],
    annotations: &[WaveformAnnotation],
) -> Result<Vec<InMemElement>, WaveformEncodeError> {
    let items = groups
        .iter()
        .enumerate()
        .map(|(i, g)| group_item(i, g))
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = vec![sequence(tags::WAVEFORM_SEQUENCE, items)];
    if !annotations.is_empty() {
        out.push(sequence(
            tags::WAVEFORM_ANNOTATION_SEQUENCE,
            annotations.iter().map(annotation_item).collect(),
        ));
    }
    Ok(out)
}
