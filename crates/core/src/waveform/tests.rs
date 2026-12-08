//! Tests of the waveform decoder, on instances written in memory.

use dicom_core::value::DataSetSequence;
use dicom_core::{DataElement, PrimitiveValue, VR};
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;
use dicom_object::mem::InMemElement;

use super::*;

const ECG12: &str = "1.2.840.10008.5.1.4.1.1.9.1.1";
const HEMODYNAMIC: &str = "1.2.840.10008.5.1.4.1.1.9.2.1";
const BASIC_VOICE: &str = "1.2.840.10008.5.1.4.1.1.9.4.1";
const GENERAL_AUDIO: &str = "1.2.840.10008.5.1.4.1.1.9.4.2";
const EXPLICIT: &str = "1.2.840.10008.1.2.1";
const IMPLICIT: &str = "1.2.840.10008.1.2";

fn el(tag: Tag, vr: VR, value: &str) -> InMemElement {
    DataElement::new(tag, vr, PrimitiveValue::from(value))
}

fn seq(tag: Tag, items: Vec<InMemDicomObject>) -> InMemElement {
    DataElement::new(tag, VR::SQ, DataSetSequence::from(items))
}

fn code_item(value: &str, scheme: &str, meaning: &str) -> InMemDicomObject {
    InMemDicomObject::from_element_iter([
        el(tags::CODE_VALUE, VR::SH, value),
        el(tags::CODING_SCHEME_DESIGNATOR, VR::SH, scheme),
        el(tags::CODE_MEANING, VR::LO, meaning),
    ])
}

fn code_seq(tag: Tag, code: (&str, &str, &str)) -> InMemElement {
    seq(tag, vec![code_item(code.0, code.1, code.2)])
}

const UV: (&str, &str, &str) = ("uV", "UCUM", "microvolt");

#[derive(Default, Clone)]
struct ChannelSpec {
    label: Option<&'static str>,
    source: Option<(&'static str, &'static str, &'static str)>,
    sensitivity: Option<&'static str>,
    units: Option<(&'static str, &'static str, &'static str)>,
    correction: Option<&'static str>,
    baseline: Option<&'static str>,
    sample_skew: Option<&'static str>,
    time_skew: Option<&'static str>,
    offset: Option<&'static str>,
    filters: [Option<&'static str>; 3],
}

impl ChannelSpec {
    /// A lead in µV at `sensitivity`, sample skew 0 as most devices.
    fn lead(label: &'static str, code: &'static str, sensitivity: &'static str) -> ChannelSpec {
        ChannelSpec {
            label: Some(label),
            source: Some((code, "MDC", label)),
            sensitivity: Some(sensitivity),
            units: Some(UV),
            correction: Some("1"),
            baseline: Some("0"),
            sample_skew: Some("0"),
            ..ChannelSpec::default()
        }
    }

    fn item(&self) -> InMemDicomObject {
        let mut obj = InMemDicomObject::new_empty();
        let text = [
            (tags::CHANNEL_LABEL, VR::SH, self.label),
            (tags::CHANNEL_SENSITIVITY, VR::DS, self.sensitivity),
            (
                tags::CHANNEL_SENSITIVITY_CORRECTION_FACTOR,
                VR::DS,
                self.correction,
            ),
            (tags::CHANNEL_BASELINE, VR::DS, self.baseline),
            (tags::CHANNEL_SAMPLE_SKEW, VR::DS, self.sample_skew),
            (tags::CHANNEL_TIME_SKEW, VR::DS, self.time_skew),
            (tags::CHANNEL_OFFSET, VR::DS, self.offset),
            (tags::FILTER_LOW_FREQUENCY, VR::DS, self.filters[0]),
            (tags::FILTER_HIGH_FREQUENCY, VR::DS, self.filters[1]),
            (tags::NOTCH_FILTER_FREQUENCY, VR::DS, self.filters[2]),
        ];
        for (tag, vr, value) in text {
            if let Some(v) = value {
                obj.put(el(tag, vr, v));
            }
        }
        if let Some(code) = self.source {
            obj.put(code_seq(tags::CHANNEL_SOURCE_SEQUENCE, code));
        }
        if let Some(code) = self.units {
            obj.put(code_seq(tags::CHANNEL_SENSITIVITY_UNITS_SEQUENCE, code));
        }
        obj.put(DataElement::new(
            tags::WAVEFORM_BITS_STORED,
            VR::US,
            PrimitiveValue::from(16u16),
        ));
        obj
    }
}

#[derive(Clone)]
struct GroupSpec {
    interpretation: &'static str,
    bits: u16,
    channels: u16,
    samples: u32,
    sampling: &'static str,
    data: Vec<u8>,
    definitions: Option<Vec<ChannelSpec>>,
    label: Option<&'static str>,
    originality: &'static str,
    time_offset: Option<&'static str>,
    padding: Option<Vec<u8>>,
}

impl GroupSpec {
    /// `SS` samples given frame by frame (one value per channel).
    fn ss(frames: &[&[i16]], definitions: Vec<ChannelSpec>) -> GroupSpec {
        let channels = definitions.len() as u16;
        GroupSpec {
            interpretation: "SS",
            bits: 16,
            channels,
            samples: frames.len() as u32,
            sampling: "500",
            data: frames
                .iter()
                .flat_map(|f| f.iter().flat_map(|v| v.to_le_bytes()))
                .collect(),
            definitions: Some(definitions),
            label: Some("RHYTHM"),
            originality: "ORIGINAL",
            time_offset: Some("0"),
            padding: None,
        }
    }

    fn item(&self) -> InMemDicomObject {
        let mut obj = InMemDicomObject::from_element_iter([
            el(tags::WAVEFORM_ORIGINALITY, VR::CS, self.originality),
            DataElement::new(
                tags::NUMBER_OF_WAVEFORM_CHANNELS,
                VR::US,
                PrimitiveValue::from(self.channels),
            ),
            DataElement::new(
                tags::NUMBER_OF_WAVEFORM_SAMPLES,
                VR::UL,
                PrimitiveValue::from(self.samples),
            ),
            el(tags::SAMPLING_FREQUENCY, VR::DS, self.sampling),
            DataElement::new(
                tags::WAVEFORM_BITS_ALLOCATED,
                VR::US,
                PrimitiveValue::from(self.bits),
            ),
            el(
                tags::WAVEFORM_SAMPLE_INTERPRETATION,
                VR::CS,
                self.interpretation,
            ),
        ]);
        let mut data = self.data.clone();
        if data.len() % 2 == 1 {
            data.push(0);
        }
        obj.put(DataElement::new(
            tags::WAVEFORM_DATA,
            VR::OB,
            PrimitiveValue::from(data),
        ));
        if let Some(label) = self.label {
            obj.put(el(tags::MULTIPLEX_GROUP_LABEL, VR::SH, label));
        }
        if let Some(t) = self.time_offset {
            obj.put(el(tags::MULTIPLEX_GROUP_TIME_OFFSET, VR::DS, t));
        }
        if let Some(p) = &self.padding {
            obj.put(DataElement::new(
                tags::WAVEFORM_PADDING_VALUE,
                VR::OB,
                PrimitiveValue::from(p.clone()),
            ));
        }
        if let Some(defs) = &self.definitions {
            obj.put(seq(
                tags::CHANNEL_DEFINITION_SEQUENCE,
                defs.iter().map(ChannelSpec::item).collect(),
            ));
        }
        obj
    }
}

fn instance(class: &str, modality: &str, groups: &[GroupSpec]) -> InMemDicomObject {
    InMemDicomObject::from_element_iter([
        el(tags::SPECIFIC_CHARACTER_SET, VR::CS, "ISO_IR 192"),
        el(tags::SOP_CLASS_UID, VR::UI, class),
        el(tags::SOP_INSTANCE_UID, VR::UI, "1.2.3.4.5"),
        el(tags::SERIES_INSTANCE_UID, VR::UI, "1.2.3.4"),
        el(tags::STUDY_INSTANCE_UID, VR::UI, "1.2.3"),
        el(tags::MODALITY, VR::CS, modality),
        el(tags::INSTANCE_NUMBER, VR::IS, "3"),
        el(tags::MANUFACTURER, VR::LO, "OxideViewer"),
        seq(
            tags::WAVEFORM_SEQUENCE,
            groups.iter().map(GroupSpec::item).collect(),
        ),
    ])
}

fn part10(obj: InMemDicomObject, syntax: &str) -> Vec<u8> {
    let file = obj.with_meta(crate::part10::file_meta(syntax)).unwrap();
    let mut bytes = Vec::new();
    file.write_all(&mut bytes).unwrap();
    bytes
}

fn decode(obj: InMemDicomObject) -> WaveformDocument {
    decode_waveform(&part10(obj, EXPLICIT)).unwrap()
}

fn decode_err(obj: InMemDicomObject) -> WaveformError {
    decode_waveform(&part10(obj, EXPLICIT)).unwrap_err()
}

/// Twelve leads I…V6 (MDC), `SS` at 2.5 µV, `frames` samples of a ramp.
fn twelve_leads(class: &str, scheme: &'static str, frames: usize) -> InMemDicomObject {
    const LEADS: [(&str, &str, &str); 12] = [
        ("I", "2:1", "5.6.3-9-1"),
        ("II", "2:2", "5.6.3-9-2"),
        ("III", "2:61", "5.6.3-9-61"),
        ("aVR", "2:62", "5.6.3-9-62"),
        ("aVL", "2:63", "5.6.3-9-63"),
        ("aVF", "2:64", "5.6.3-9-64"),
        ("V1", "2:3", "5.6.3-9-3"),
        ("V2", "2:4", "5.6.3-9-4"),
        ("V3", "2:5", "5.6.3-9-5"),
        ("V4", "2:6", "5.6.3-9-6"),
        ("V5", "2:7", "5.6.3-9-7"),
        ("V6", "2:8", "5.6.3-9-8"),
    ];
    let defs = LEADS
        .iter()
        .map(|(label, mdc, scp)| {
            let mut c = ChannelSpec::lead(label, mdc, "2.5");
            if scheme == "SCPECG" {
                c.source = Some((scp, "SCPECG", label));
            }
            c
        })
        .collect();
    let rows: Vec<Vec<i16>> = (0..frames)
        .map(|s| (0..12).map(|c| (s * 12 + c) as i16).collect())
        .collect();
    let rows: Vec<&[i16]> = rows.iter().map(Vec::as_slice).collect();
    instance(class, "ECG", &[GroupSpec::ss(&rows, defs)])
}

#[test]
fn scales_samples_by_sensitivity_correction_and_baseline() {
    let channel = ChannelSpec {
        sensitivity: Some("2.5"),
        correction: Some("1.1"),
        baseline: Some("100"),
        ..ChannelSpec::lead("II", "2:2", "2.5")
    };
    let doc = decode(instance(
        ECG12,
        "ECG",
        &[GroupSpec::ss(&[&[0], &[100], &[-4]], vec![channel])],
    ));
    let values = &doc.groups[0].channels[0].values;
    // s × 2.5 × 1.1 + 100: the baseline is neither in LSB nor corrected.
    assert_eq!(values.len(), 3);
    for (v, expected) in values.iter().zip([100.0, 375.0, 89.0]) {
        assert!((f64::from(*v) - expected).abs() < 1e-4, "{v} ≠ {expected}");
    }
    let c = &doc.groups[0].channels[0];
    assert_eq!(c.sensitivity, Some(2.5));
    assert_eq!(c.correction, 1.1);
    assert_eq!(c.baseline, 100.0);
    // Defaults 1, 1, 0 without correction nor baseline.
    let bare = ChannelSpec {
        correction: None,
        baseline: None,
        ..ChannelSpec::lead("I", "2:1", "5")
    };
    let doc = decode(instance(
        ECG12,
        "ECG",
        &[GroupSpec::ss(&[&[-3]], vec![bare])],
    ));
    assert_eq!(doc.groups[0].channels[0].values, [-15.0]);
}

#[test]
fn units_come_from_the_sensitivity_units() {
    let with = |units| ChannelSpec {
        units: Some(units),
        ..ChannelSpec::lead("I", "2:1", "1")
    };
    let doc = decode(instance(
        HEMODYNAMIC,
        "HD",
        &[GroupSpec::ss(
            &[&[1, 1, 1, 1, 1]],
            vec![
                with(UV),
                with(("mV", "UCUM", "millivolt")),
                with(("V", "UCUM", "volt")),
                with(("mm[Hg]", "UCUM", "mmHg")),
                with(("MV", "99LOCAL", "millivolt")),
            ],
        )],
    ));
    let channels = &doc.groups[0].channels;
    assert_eq!(
        channels[0].units,
        Some(Code::new("uV", "UCUM", "microvolt"))
    );
    let mv: Vec<_> = channels.iter().map(Channel::millivolts_per_unit).collect();
    assert_eq!(mv, [Some(1e-3), Some(1.0), Some(1e3), None, None]);
    assert_eq!(doc.kind, WaveformKind::Other);
    assert_eq!(
        doc.notes,
        [WaveformNote::UnitNotUcum {
            group: 0,
            channel: 4
        }]
    );
    // An ECG says the channels it cannot draw in mm/mV.
    let mut ecg = twelve_leads(ECG12, "MDC", 2);
    let mut group = GroupSpec::ss(&[&[1]], vec![with(("mm[Hg]", "UCUM", "mmHg"))]);
    group.label = None;
    ecg.put(seq(tags::WAVEFORM_SEQUENCE, vec![group.item()]));
    let doc = decode(ecg);
    assert_eq!(
        doc.notes,
        [WaveformNote::NotVoltage {
            group: 0,
            channel: 0
        }]
    );
    // Without sensitivity: raw values, no unit, said.
    let raw = ChannelSpec {
        sensitivity: None,
        ..ChannelSpec::lead("I", "2:1", "1")
    };
    let doc = decode(instance(ECG12, "ECG", &[GroupSpec::ss(&[&[7]], vec![raw])]));
    let c = &doc.groups[0].channels[0];
    assert_eq!((c.units.as_ref(), c.values[0]), (None, 7.0));
    assert_eq!(
        doc.notes,
        [WaveformNote::Uncalibrated {
            group: 0,
            channel: 0
        }]
    );
}

#[test]
fn reads_every_sample_interpretation() {
    let cases: [(&str, u16, Vec<u8>, [f64; 2]); 10] = [
        ("SB", 8, vec![0x80, 0x7F], [-128.0, 127.0]),
        ("UB", 8, vec![0x00, 0xFF], [0.0, 255.0]),
        ("MB", 8, vec![0x00, 0x80], [-32124.0, 32124.0]),
        ("AB", 8, vec![0x00, 0x80], [-8.0, 8.0]),
        (
            "SS",
            16,
            [-2i16, 300].iter().flat_map(|v| v.to_le_bytes()).collect(),
            [-2.0, 300.0],
        ),
        (
            "US",
            16,
            [65535u16, 2].iter().flat_map(|v| v.to_le_bytes()).collect(),
            [65535.0, 2.0],
        ),
        (
            "SL",
            32,
            [-70000i32, 1 << 20]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            [-70000.0, 1048576.0],
        ),
        (
            "UL",
            32,
            [3_000_000_000u32, 5]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            [3e9, 5.0],
        ),
        (
            "SV",
            64,
            [-(1i64 << 40), 9]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            [-(2f64.powi(40)), 9.0],
        ),
        (
            "UV",
            64,
            [1u64 << 50, 3]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
            [2f64.powi(50), 3.0],
        ),
    ];
    for (interpretation, bits, data, expected) in cases {
        let group = GroupSpec {
            interpretation,
            bits,
            channels: 1,
            samples: 2,
            data,
            definitions: Some(vec![ChannelSpec {
                sensitivity: Some("1"),
                units: Some(UV),
                ..ChannelSpec::default()
            }]),
            ..GroupSpec::ss(&[], vec![])
        };
        let doc = decode(instance(GENERAL_AUDIO, "AU", std::slice::from_ref(&group)));
        let g = &doc.groups[0];
        assert_eq!(g.interpretation.as_str(), interpretation);
        let got: Vec<f64> = g.channels[0].values.iter().map(|v| f64::from(*v)).collect();
        assert_eq!(got, expected, "{interpretation}");
        // Another width is refused.
        let wrong = GroupSpec {
            bits: if bits == 8 { 16 } else { 8 },
            ..group
        };
        assert!(
            matches!(
                decode_err(instance(GENERAL_AUDIO, "AU", &[wrong])),
                WaveformError::BitsMismatch { group: 0, .. }
            ),
            "{interpretation}"
        );
    }
    let unknown = GroupSpec {
        interpretation: "XX",
        ..GroupSpec::ss(&[&[1]], vec![ChannelSpec::default()])
    };
    assert_eq!(
        decode_err(instance(GENERAL_AUDIO, "AU", &[unknown])),
        WaveformError::UnknownInterpretation {
            group: 0,
            value: "XX".into()
        }
    );
}

#[test]
fn g711_matches_the_itu_tables() {
    for code in 0..=255u8 {
        assert_eq!(
            g711::mu_law(code),
            MU_LAW_ITU[usize::from(code)],
            "μ {code:#04x}"
        );
        assert_eq!(
            g711::a_law(code),
            A_LAW_ITU[usize::from(code)],
            "A {code:#04x}"
        );
    }
    assert_eq!(g711::MU_LAW, MU_LAW_ITU);
    assert_eq!(g711::A_LAW, A_LAW_ITU);
    assert_eq!((g711::mu_law(0x7F), g711::mu_law(0xFF)), (0, 0));
    // The rows of G.711 (1988) tables 1a and 2a: (character signal, decoder
    // output value y_n in 13-bit A-law / 14-bit μ-law units). A-law: the
    // signal before inversion of the even bits (column 6), as DICOM stores
    // it; the inverted one (`^ 0x55`) is what a telephone line carries.
    for (code, y) in [
        (0b1000_0000, 1),
        (0b1010_0000, 66),
        (0b1011_0000, 132),
        (0b1100_0000, 264),
        (0b1101_0000, 528),
        (0b1110_0000, 1056),
        (0b1111_0000, 2112),
        (0b1111_1111, 4032),
    ] {
        assert_eq!(g711::a_law(code), y * 8, "A {code:#010b}");
        // Table 1b: the same magnitudes with bit 1 at 0.
        assert_eq!(g711::a_law(code & 0x7f), -y * 8, "A {code:#010b}");
    }
    for (code, y) in [
        (0b1000_0000, 8031),
        (0b1000_1111, 4191),
        (0b1001_1111, 2079),
        (0b1010_1111, 1023),
        (0b1011_1111, 495),
        (0b1100_1111, 231),
        (0b1101_1111, 99),
        (0b1110_1111, 33),
        (0b1111_1110, 2),
        (0b1111_1111, 0),
    ] {
        assert_eq!(g711::mu_law(code), y * 4, "μ {code:#010b}");
        assert_eq!(g711::mu_law(code & 0x7f), -y * 4, "μ {code:#010b}");
    }
}

#[test]
fn padding_value_is_a_gap() {
    let mut group = GroupSpec::ss(
        &[&[5], &[-32768], &[0], &[7]],
        vec![ChannelSpec::lead("II", "2:2", "1")],
    );
    group.padding = Some((-32768i16).to_le_bytes().to_vec());
    let doc = decode(instance(ECG12, "ECG", &[group.clone()]));
    let values = &doc.groups[0].channels[0].values;
    assert_eq!(values[0], 5.0);
    assert!(values[1].is_nan());
    assert_eq!(&values[2..], [0.0, 7.0]);
    assert!(doc.notes.is_empty());
    // A gap plays as silence.
    assert_eq!(doc.groups[0].normalized(0)[1], 0.0);
    // Padding 0, which real samples take: ignored, said (W3).
    group.padding = Some(vec![0, 0]);
    let doc = decode(instance(ECG12, "ECG", &[group.clone()]));
    let values = &doc.groups[0].channels[0].values;
    assert_eq!(values.as_slice(), [5.0, -32768.0, 0.0, 7.0]);
    assert_eq!(
        doc.notes,
        [WaveformNote::PaddingIgnored { group: 0, value: 0 }]
    );
    // The middle of an unsigned range too.
    let ub = GroupSpec {
        interpretation: "UB",
        bits: 8,
        channels: 1,
        samples: 3,
        data: vec![128, 0, 255],
        padding: Some(vec![128, 0]),
        ..group.clone()
    };
    let doc = decode(instance(BASIC_VOICE, "AU", &[ub]));
    assert_eq!(doc.groups[0].channels[0].values, [128.0, 0.0, 255.0]);
    assert_eq!(
        doc.notes,
        [WaveformNote::PaddingIgnored {
            group: 0,
            value: 128
        }]
    );
    // An undeclared extreme is a value.
    group.padding = None;
    let doc = decode(instance(ECG12, "ECG", &[group]));
    assert_eq!(doc.groups[0].channels[0].values[1], -32768.0);
}

#[test]
fn sample_skew_shifts_the_channel() {
    let channels = vec![
        ChannelSpec {
            sample_skew: Some("2"),
            ..ChannelSpec::lead("I", "2:1", "1")
        },
        ChannelSpec {
            sample_skew: None,
            time_skew: Some("0.01"),
            offset: Some("0.001"),
            ..ChannelSpec::lead("II", "2:2", "1")
        },
        ChannelSpec::lead("III", "2:61", "1"),
    ];
    let doc = decode(instance(
        ECG12,
        "ECG",
        &[GroupSpec::ss(&[&[1, 2, 3], &[4, 5, 6]], channels)],
    ));
    let g = &doc.groups[0];
    let offsets: Vec<f64> = g.channels.iter().map(|c| c.offset_s).collect();
    assert!((offsets[0] - 0.004).abs() < 1e-12, "{offsets:?}");
    assert!((offsets[1] - 0.011).abs() < 1e-12, "{offsets:?}");
    assert_eq!(offsets[2], 0.0);
    assert!((g.time_s(0, 1) - 0.006).abs() < 1e-12);
    assert!((g.time_s(2, 1) - 0.002).abs() < 1e-12);
}

#[test]
fn reads_several_multiplex_groups() {
    let lead = || vec![ChannelSpec::lead("II", "2:2", "1")];
    let long: Vec<[i16; 1]> = (0..1000).map(|i| [i as i16]).collect();
    let long: Vec<&[i16]> = long.iter().map(|f| f.as_slice()).collect();
    let short: Vec<[i16; 1]> = (0..600).map(|i| [-(i as i16)]).collect();
    let short: Vec<&[i16]> = short.iter().map(|f| f.as_slice()).collect();
    let rhythm = GroupSpec::ss(&long, lead());
    let median = GroupSpec {
        label: Some("MEDIAN BEAT"),
        originality: "DERIVED",
        time_offset: Some("250.5"),
        ..GroupSpec::ss(&short, lead())
    };
    let doc = decode(instance(ECG12, "ECG", &[rhythm.clone(), median.clone()]));
    assert_eq!(doc.groups.len(), 2);
    let (r, m) = (&doc.groups[0], &doc.groups[1]);
    assert_eq!(r.label.as_deref(), Some("RHYTHM"));
    assert_eq!(m.label.as_deref(), Some("MEDIAN BEAT"));
    assert_eq!(
        (r.originality, m.originality),
        (Some(Originality::Original), Some(Originality::Derived))
    );
    assert_eq!((r.samples, m.samples), (1000, 600));
    assert_eq!((r.duration_s(), m.duration_s()), (2.0, 1.2));
    assert_eq!((r.time_offset_ms, m.time_offset_ms), (0.0, 250.5));
    assert_eq!(m.channels[0].values[599], -599.0);
    assert_eq!((r.median, m.median), (false, true));
    assert_eq!(doc.display_group(), Some(0));
    // A median without a label (GE MUSE): DERIVED, < 2 s, beside a longer
    // ORIGINAL group (W11); a label in another case counts too.
    let unlabelled = GroupSpec {
        label: None,
        ..median.clone()
    };
    let doc = decode(instance(
        ECG12,
        "ECG",
        &[unlabelled.clone(), rhythm.clone()],
    ));
    assert_eq!((doc.groups[0].median, doc.groups[1].median), (true, false));
    assert_eq!(doc.display_group(), Some(1));
    let lower = GroupSpec {
        label: Some("Median"),
        originality: "ORIGINAL",
        ..median
    };
    assert!(decode(instance(ECG12, "ECG", &[lower])).groups[0].median);
    // A DERIVED group alone, or as long as the ORIGINAL one, is not.
    let doc = decode(instance(ECG12, "ECG", std::slice::from_ref(&unlabelled)));
    assert!(!doc.groups[0].median);
    let derived_long = GroupSpec {
        label: None,
        originality: "DERIVED",
        ..rhythm.clone()
    };
    let doc = decode(instance(ECG12, "ECG", &[rhythm, derived_long]));
    assert!(!doc.groups[1].median);
}

fn annotation(elements: Vec<InMemElement>) -> InMemDicomObject {
    InMemDicomObject::from_element_iter(elements)
}

fn channels(pairs: &[u16]) -> InMemElement {
    DataElement::new(
        tags::REFERENCED_WAVEFORM_CHANNELS,
        VR::US,
        PrimitiveValue::U16(pairs.iter().copied().collect()),
    )
}

#[test]
fn reads_annotations() {
    let mut obj = twelve_leads(ECG12, "SCPECG", 10);
    let mut annotations = vec![
        // A global measurement: (1, 0), no Temporal Range Type.
        annotation(vec![
            code_seq(
                tags::CONCEPT_NAME_CODE_SEQUENCE,
                ("5.13.5-7", "SCPECG", "PR Interval"),
            ),
            el(tags::NUMERIC_VALUE, VR::DS, "160"),
            code_seq(tags::MEASUREMENT_UNITS_CODE_SEQUENCE, ("ms", "UCUM", "ms")),
            channels(&[1, 0]),
            DataElement::new(
                tags::ANNOTATION_GROUP_NUMBER,
                VR::US,
                PrimitiveValue::from(1u16),
            ),
        ]),
        // The same on one lead: a mark, not in the table (W8).
        annotation(vec![
            code_seq(
                tags::CONCEPT_NAME_CODE_SEQUENCE,
                ("5.13.5-7", "SCPECG", "PR Interval"),
            ),
            el(tags::NUMERIC_VALUE, VR::DS, "158"),
            channels(&[1, 2]),
        ]),
        // An R peak on II at sample 120.
        annotation(vec![
            code_seq(
                tags::CONCEPT_NAME_CODE_SEQUENCE,
                ("10:576", "MDC", "R wave"),
            ),
            channels(&[1, 2]),
            el(tags::TEMPORAL_RANGE_TYPE, VR::CS, "POINT"),
            DataElement::new(
                tags::REFERENCED_SAMPLE_POSITIONS,
                VR::UL,
                PrimitiveValue::from(120u32),
            ),
        ]),
        // A P wave as a segment in seconds, on every channel.
        annotation(vec![
            code_seq(
                tags::CONCEPT_NAME_CODE_SEQUENCE,
                ("10:256", "MDC", "P wave"),
            ),
            code_seq(tags::CONCEPT_CODE_SEQUENCE, ("1", "99X", "present")),
            channels(&[1, 0]),
            el(tags::TEMPORAL_RANGE_TYPE, VR::CS, "SEGMENT"),
            el(tags::REFERENCED_TIME_OFFSETS, VR::DS, "0.1\\0.2"),
        ]),
        // The device's interpretation.
        annotation(vec![
            el(
                tags::UNFORMATTED_TEXT_VALUE,
                VR::ST,
                "Rythme sinusal normal",
            ),
            channels(&[1, 0]),
        ]),
    ];
    // 96 empty items, as ECGToolkit writes them.
    annotations.extend((0..96).map(|_| annotation(vec![channels(&[1, 0])])));
    obj.put(seq(tags::WAVEFORM_ANNOTATION_SEQUENCE, annotations));
    let doc = decode(obj);
    assert_eq!(doc.annotations.len(), 5);
    assert_eq!(doc.notes, [WaveformNote::EmptyAnnotations(96)]);
    let [pr, pr_lead, r, p, text] = &doc.annotations[..] else {
        unreachable!()
    };
    assert_eq!(
        pr.content,
        AnnotationContent::Numeric {
            name: Code::new("5.13.5-7", "SCPECG", "PR Interval"),
            value: 160.0,
            units: Some(Code::new("ms", "UCUM", "ms")),
        }
    );
    assert_eq!(
        (pr.channels.as_slice(), pr.group_number),
        (&[(1, 0)][..], Some(1))
    );
    assert!(pr.is_global());
    assert!(!pr_lead.is_global());
    assert_eq!(r.channels, [(1, 2)]);
    assert_eq!(r.range_type, Some(TemporalRangeType::Point));
    assert_eq!(
        r.reference,
        Some(TemporalReference::SamplePositions(vec![120]))
    );
    assert_eq!(
        r.content,
        AnnotationContent::Concept(Code::new("10:576", "MDC", "R wave"))
    );
    assert!(!r.is_global());
    assert!(
        matches!(&p.content, AnnotationContent::Coded { value, .. } if value.meaning == "present")
    );
    assert_eq!(p.range_type, Some(TemporalRangeType::Segment));
    assert_eq!(
        p.reference,
        Some(TemporalReference::TimeOffsets(vec![0.1, 0.2]))
    );
    assert!(!p.is_global());
    assert_eq!(
        text.content,
        AnnotationContent::Text("Rythme sinusal normal".into())
    );
    assert!(text.is_global());
}

#[test]
fn reads_filters_and_acquisition_context() {
    let channel = ChannelSpec {
        filters: [Some("0.05"), Some("150"), Some("50")],
        ..ChannelSpec::lead("I", "2:1", "5")
    };
    let mut obj = instance(ECG12, "ECG", &[GroupSpec::ss(&[&[1]], vec![channel])]);
    obj.put(el(tags::ACQUISITION_DATE_TIME, VR::DT, "20261125101500"));
    obj.put(el(tags::MANUFACTURER_MODEL_NAME, VR::LO, "ELI 250"));
    obj.put(el(tags::WAVEFORM_DATA_DISPLAY_SCALE, VR::DS, "25"));
    obj.put(seq(
        tags::ACQUISITION_CONTEXT_SEQUENCE,
        vec![
            InMemDicomObject::from_element_iter([
                el(tags::VALUE_TYPE, VR::CS, "CODE"),
                code_seq(
                    tags::CONCEPT_NAME_CODE_SEQUENCE,
                    ("3401", "DCM", "ECG Control Variable"),
                ),
                code_seq(tags::CONCEPT_CODE_SEQUENCE, ("3403", "DCM", "Resting")),
            ]),
            InMemDicomObject::from_element_iter([
                el(tags::VALUE_TYPE, VR::CS, "NUMERIC"),
                code_seq(
                    tags::CONCEPT_NAME_CODE_SEQUENCE,
                    ("8867-4", "LN", "Heart rate"),
                ),
                el(tags::NUMERIC_VALUE, VR::DS, "75"),
                code_seq(
                    tags::MEASUREMENT_UNITS_CODE_SEQUENCE,
                    ("/min", "UCUM", "per minute"),
                ),
            ]),
            InMemDicomObject::from_element_iter([
                el(tags::VALUE_TYPE, VR::CS, "TEXT"),
                code_seq(
                    tags::CONCEPT_NAME_CODE_SEQUENCE,
                    ("121106", "DCM", "Comment"),
                ),
                el(tags::TEXT_VALUE, VR::UT, "patient calme"),
            ]),
        ],
    ));
    let doc = decode(obj);
    assert_eq!(
        doc.groups[0].channels[0].filters,
        Filters {
            low_hz: Some(0.05),
            high_hz: Some(150.0),
            notch_hz: Some(50.0)
        }
    );
    assert_eq!(
        doc.acquisition,
        [
            ("ECG Control Variable".to_owned(), "Resting".to_owned()),
            ("Heart rate".to_owned(), "75 /min".to_owned()),
            ("Comment".to_owned(), "patient calme".to_owned()),
        ]
    );
    assert_eq!(doc.acquisition_datetime.as_deref(), Some("20261125101500"));
    assert_eq!(doc.model.as_deref(), Some("ELI 250"));
    assert_eq!(doc.manufacturer.as_deref(), Some("OxideViewer"));
    assert_eq!(doc.display_scale_mm_s, Some(25.0));
    assert_eq!(
        (doc.sop_uid.as_str(), doc.series_uid.as_str()),
        ("1.2.3.4.5", "1.2.3.4")
    );
    assert_eq!(
        (doc.modality.as_str(), doc.instance_number),
        ("ECG", Some(3))
    );
}

#[test]
fn refuses_beyond_the_sample_budget() {
    // Declared counts beyond the budget, with almost no data: refused on
    // the counts, before any allocation or length check.
    let huge = GroupSpec {
        channels: 13,
        samples: 6 << 20,
        ..GroupSpec::ss(&[&[1]], vec![ChannelSpec::default()])
    };
    assert_eq!(
        decode_err(instance(ECG12, "ECG", &[huge])),
        WaveformError::TooManySamples {
            samples: 13 * (6 << 20),
            max: MAX_WAVEFORM_SAMPLES
        }
    );
    // Summed over the groups.
    let half = GroupSpec {
        channels: 1,
        samples: 40 << 20,
        ..GroupSpec::ss(&[&[1]], vec![ChannelSpec::default()])
    };
    assert!(matches!(
        decode_err(instance(ECG12, "ECG", &[half.clone(), half])),
        WaveformError::TooManySamples { .. }
    ));
}

#[test]
fn refuses_inconsistent_lengths() {
    let short = GroupSpec {
        samples: 3,
        ..GroupSpec::ss(&[&[1, 2], &[3, 4]], vec![ChannelSpec::default(); 2])
    };
    assert_eq!(
        decode_err(instance(ECG12, "ECG", &[short])),
        WaveformError::DataTooShort {
            group: 0,
            expected: 12,
            actual: 8
        }
    );
    // Longer: the rest is ignored, said.
    let long = GroupSpec {
        samples: 1,
        ..GroupSpec::ss(
            &[&[1, 2], &[3, 4]],
            vec![ChannelSpec::lead("I", "2:1", "1"); 2],
        )
    };
    let doc = decode(instance(ECG12, "ECG", &[long]));
    assert_eq!(doc.groups[0].channels[1].values, [2.0]);
    assert_eq!(doc.notes, [WaveformNote::ExcessData { group: 0, bytes: 4 }]);
    // An odd count of 8-bit samples padded to an even length is not excess.
    let odd = GroupSpec {
        interpretation: "SB",
        bits: 8,
        channels: 1,
        samples: 3,
        data: vec![1, 2, 3],
        ..GroupSpec::ss(&[], vec![ChannelSpec::lead("I", "2:1", "1")])
    };
    let doc = decode(instance(GENERAL_AUDIO, "AU", &[odd]));
    assert_eq!(doc.groups[0].channels[0].values, [1.0, 2.0, 3.0]);
    assert!(doc.notes.is_empty());
    // Missing attributes are named.
    let mut item = GroupSpec::ss(&[&[1]], vec![ChannelSpec::default()]).item();
    item.remove_element(tags::SAMPLING_FREQUENCY);
    let mut obj = instance(ECG12, "ECG", &[]);
    obj.put(seq(tags::WAVEFORM_SEQUENCE, vec![item]));
    assert_eq!(
        decode_err(obj),
        WaveformError::Attribute {
            group: 0,
            attribute: GroupAttribute::SamplingFrequency
        }
    );
}

#[test]
fn a_class_without_waveform_is_said() {
    let mut obj = twelve_leads(ECG12, "MDC", 1);
    obj.remove_element(tags::WAVEFORM_SEQUENCE);
    assert_eq!(decode_err(obj), WaveformError::NoWaveform(ECG12.into()));
    assert!(matches!(
        decode_waveform(b"not a dicom file"),
        Err(WaveformError::Parse(_))
    ));
}

#[test]
fn kind_of_every_waveform_class() {
    use WaveformKind::*;
    let expected = [
        ("1.2.840.10008.5.1.4.1.1.9.1.1", Ecg),
        ("1.2.840.10008.5.1.4.1.1.9.1.2", Ecg),
        ("1.2.840.10008.5.1.4.1.1.9.1.3", Ecg),
        ("1.2.840.10008.5.1.4.1.1.9.1.4", Ecg),
        ("1.2.840.10008.5.1.4.1.1.9.2.1", Other),
        ("1.2.840.10008.5.1.4.1.1.9.3.1", Other),
        ("1.2.840.10008.5.1.4.1.1.9.4.1", Audio),
        ("1.2.840.10008.5.1.4.1.1.9.4.2", Audio),
        ("1.2.840.10008.5.1.4.1.1.9.5.1", Other),
        ("1.2.840.10008.5.1.4.1.1.9.6.1", Other),
        ("1.2.840.10008.5.1.4.1.1.9.6.2", Other),
        ("1.2.840.10008.5.1.4.1.1.9.7.1", Other),
        ("1.2.840.10008.5.1.4.1.1.9.7.2", Other),
        ("1.2.840.10008.5.1.4.1.1.9.7.3", Other),
        ("1.2.840.10008.5.1.4.1.1.9.7.4", Other),
        ("1.2.840.10008.5.1.4.1.1.9.8.1", Other),
    ];
    assert_eq!(WaveformClass::ALL.len(), expected.len());
    for (uid, kind) in expected {
        let class = WaveformClass::from_uid(uid).unwrap();
        assert_eq!((class.uid(), class.kind()), (uid, kind));
        assert!(is_waveform_class(uid));
        let channel = ChannelSpec {
            source: None,
            ..ChannelSpec::lead("C1", "", "1")
        };
        let doc = decode(instance(
            uid,
            "OT",
            &[GroupSpec::ss(&[&[1]], vec![channel])],
        ));
        assert_eq!((doc.class, doc.kind), (Some(class), kind), "{uid}");
    }
    assert!(!is_waveform_class("1.2.840.10008.5.1.4.1.1.2"));
    // W4: twelve CID 3001 leads make an ECG of a hemodynamic instance
    // (GE MACLB), in SCP-ECG as in MDC; seven do not.
    for scheme in ["SCPECG", "MDC"] {
        let doc = decode(twelve_leads(HEMODYNAMIC, scheme, 2));
        assert_eq!(doc.kind, Ecg, "{scheme}");
    }
    let mut seven = twelve_leads(HEMODYNAMIC, "MDC", 1);
    let defs: Vec<ChannelSpec> = (0..12)
        .map(|i| {
            let mut c = ChannelSpec::lead("x", "2:1", "1");
            if i >= 7 {
                c.source = Some(("2:1000", "MDC", "not a lead"));
            }
            c
        })
        .collect();
    let row: Vec<i16> = vec![0; 12];
    seven.put(seq(
        tags::WAVEFORM_SEQUENCE,
        vec![GroupSpec::ss(&[&row], defs).item()],
    ));
    assert_eq!(decode(seven).kind, Other);
    // A class that is not a waveform class, read for its Waveform Sequence.
    let doc = decode(twelve_leads("1.2.840.10008.5.1.4.1.1.12.1", "MDC", 1));
    assert_eq!((doc.class, doc.kind), (None, Ecg));
    assert_eq!(
        doc.notes,
        [WaveformNote::UnknownClass(
            "1.2.840.10008.5.1.4.1.1.12.1".into()
        )]
    );
}

#[test]
fn recognises_cid_3001_lead_codes() {
    assert!(is_ecg_lead(&Code::new("2:61", "MDC", "Lead III")));
    assert!(is_ecg_lead(&Code::new("5.6.3-9-61", "SCPECG", "Lead III")));
    assert!(is_ecg_lead(&Code::new("2:31", "MDC", "Derived lead I")));
    assert!(!is_ecg_lead(&Code::new("2:40", "MDC", "?")));
    assert!(!is_ecg_lead(&Code::new("2:1", "LN", "?")));
    assert!(!is_ecg_lead(&Code::new("8867-4", "LN", "Heart rate")));
}

#[test]
fn channels_without_definitions_are_read_raw() {
    // The Basic Voice of Weasis: UB at 8 kHz, no Channel Definition
    // Sequence (W5).
    let group = GroupSpec {
        interpretation: "UB",
        bits: 8,
        channels: 1,
        samples: 4,
        sampling: "8000",
        data: vec![128, 0, 255, 192],
        definitions: None,
        label: None,
        ..GroupSpec::ss(&[], vec![])
    };
    let doc = decode(instance(BASIC_VOICE, "AU", &[group]));
    assert_eq!(doc.kind, WaveformKind::Audio);
    let c = &doc.groups[0].channels[0];
    assert_eq!(
        (c.label.as_ref(), c.units.as_ref(), c.sensitivity),
        (None, None, None)
    );
    assert_eq!(c.values, [128.0, 0.0, 255.0, 192.0]);
    assert_eq!(doc.notes, [WaveformNote::NoChannelDefinitions { group: 0 }]);
    // UB plays centred on 128 (W2).
    assert_eq!(doc.groups[0].normalized(0), [0.0, -1.0, 127.0 / 128.0, 0.5]);
    // Fewer definitions than channels.
    let partial = GroupSpec {
        channels: 2,
        ..GroupSpec::ss(&[&[1, 2]], vec![ChannelSpec::lead("I", "2:1", "2")])
    };
    let doc = decode(instance(GENERAL_AUDIO, "AU", &[partial]));
    let values: Vec<f32> = doc.groups[0].channels.iter().map(|c| c.values[0]).collect();
    assert_eq!(values, [2.0, 2.0]);
    assert_eq!(
        doc.notes,
        [WaveformNote::ChannelDefinitionCount {
            group: 0,
            defined: 1,
            channels: 2
        }]
    );
}

#[test]
fn reads_implicit_vr_little_endian() {
    let obj = twelve_leads(ECG12, "SCPECG", 4);
    let mut obj = obj;
    // Waveform Data as OW words, as ECGToolkit writes it.
    let words: Vec<u16> = (0..48u16).collect();
    let mut item = obj.get(tags::WAVEFORM_SEQUENCE).unwrap().items().unwrap()[0].clone();
    item.put(DataElement::new(
        tags::WAVEFORM_DATA,
        VR::OW,
        PrimitiveValue::U16(words.into_iter().collect()),
    ));
    obj.put(seq(tags::WAVEFORM_SEQUENCE, vec![item]));
    let explicit = decode_waveform(&part10(obj.clone(), EXPLICIT)).unwrap();
    let implicit = decode_waveform(&part10(obj, IMPLICIT)).unwrap();
    assert_eq!(implicit, explicit);
    assert_eq!(
        implicit.groups[0].channels[2].values,
        [5.0, 35.0, 65.0, 95.0]
    );
    assert_eq!(
        implicit.groups[0].channels[2]
            .source
            .as_ref()
            .unwrap()
            .value,
        "5.6.3-9-61"
    );
}

#[test]
fn texts_follow_the_character_set() {
    let mut obj = twelve_leads(ECG12, "MDC", 1);
    obj.put(el(tags::SPECIFIC_CHARACTER_SET, VR::CS, "ISO_IR 100"));
    obj.put(seq(
        tags::WAVEFORM_ANNOTATION_SEQUENCE,
        vec![annotation(vec![
            DataElement::new(
                tags::UNFORMATTED_TEXT_VALUE,
                VR::ST,
                PrimitiveValue::from("Repolarisation précoce"),
            ),
            channels(&[1, 0]),
        ])],
    ));
    let bytes = part10(obj, EXPLICIT);
    // Written in Latin-1 (é = 0xE9), read back as text.
    assert!(bytes.windows(3).any(|w| w == b"pr\xe9"));
    let doc = decode_waveform(&bytes).unwrap();
    assert_eq!(
        doc.annotations[0].content,
        AnnotationContent::Text("Repolarisation précoce".into())
    );
}

/// Parses a 16-bit PCM WAV file: (channels, rate, interleaved samples).
fn read_wav(bytes: &[u8]) -> (u16, u32, Vec<i16>) {
    assert_eq!(&bytes[0..4], b"RIFF");
    let riff = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    assert_eq!(riff + 8, bytes.len());
    assert_eq!(&bytes[8..16], b"WAVEfmt ");
    assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 16);
    assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), 1, "PCM");
    let channels = u16::from_le_bytes([bytes[22], bytes[23]]);
    let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let byte_rate = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
    let align = u16::from_le_bytes([bytes[32], bytes[33]]);
    assert_eq!(u16::from_le_bytes([bytes[34], bytes[35]]), 16);
    assert_eq!(
        (align, byte_rate),
        (channels * 2, rate * u32::from(channels) * 2)
    );
    assert_eq!(&bytes[36..40], b"data");
    let len = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
    assert_eq!(len + 44, bytes.len());
    let samples = bytes[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| i16::from_le_bytes(b))
        .collect();
    (channels, rate, samples)
}

#[test]
fn to_wav_round_trips() {
    // Stereo SS with a sensitivity: the samples come back as written.
    let channel = |label| ChannelSpec {
        baseline: Some("3"),
        correction: Some("2"),
        ..ChannelSpec::lead(label, "", "0.5")
    };
    let frames: [&[i16]; 3] = [&[-32768, 32767], &[0, -1], &[1000, -1000]];
    let group = GroupSpec {
        sampling: "44100",
        ..GroupSpec::ss(&frames, vec![channel("L"), channel("R")])
    };
    let doc = decode(instance(GENERAL_AUDIO, "AU", &[group]));
    let (channels, rate, samples) = read_wav(&to_wav(&doc.groups[0]).unwrap());
    assert_eq!((channels, rate), (2, 44100));
    assert_eq!(samples, [-32768, 32767, 0, -1, 1000, -1000]);
    // μ-law: the 16-bit G.711 expansion, exactly.
    let codes: Vec<u8> = (0..=255).collect();
    let group = GroupSpec {
        interpretation: "MB",
        bits: 8,
        channels: 1,
        samples: 256,
        sampling: "8000",
        data: codes.clone(),
        definitions: None,
        ..GroupSpec::ss(&[], vec![])
    };
    let doc = decode(instance(BASIC_VOICE, "AU", &[group]));
    let (channels, rate, samples) = read_wav(&to_wav(&doc.groups[0]).unwrap());
    assert_eq!((channels, rate), (1, 8000));
    assert_eq!(samples, MU_LAW_ITU);
    // UB centred on 128, 8 bits scaled to 16.
    let group = GroupSpec {
        interpretation: "UB",
        bits: 8,
        channels: 1,
        samples: 3,
        sampling: "8000",
        data: vec![128, 0, 255],
        definitions: None,
        ..GroupSpec::ss(&[], vec![])
    };
    let doc = decode(instance(BASIC_VOICE, "AU", &[group]));
    let (_, _, samples) = read_wav(&to_wav(&doc.groups[0]).unwrap());
    assert_eq!(samples, [0, -32768, 127 * 256]);
    // A group without channels has no WAV.
    let mut empty = doc.groups[0].clone();
    empty.channels.clear();
    assert_eq!(to_wav(&empty), Err(WavError::NoChannels));
}

#[test]
fn the_document_serialises_and_splits_its_values() {
    let mut obj = twelve_leads(ECG12, "MDC", 3);
    obj.put(seq(
        tags::WAVEFORM_ANNOTATION_SEQUENCE,
        vec![annotation(vec![
            el(tags::UNFORMATTED_TEXT_VALUE, VR::ST, "texte"),
            channels(&[1, 0]),
        ])],
    ));
    let doc = decode(obj);
    let json = serde_json::to_string(&doc).unwrap();
    assert_eq!(
        serde_json::from_str::<WaveformDocument>(&json).unwrap(),
        doc
    );
    let mut light = doc.clone();
    let values = light.take_values();
    assert_eq!(values.len(), 12);
    assert!(light.groups[0].channels.iter().all(|c| c.values.is_empty()));
    assert!(!light.restore_values(values[1..].to_vec()));
    assert!(light.restore_values(values));
    assert_eq!(light, doc);
    let error = WaveformError::DataTooShort {
        group: 1,
        expected: 4,
        actual: 2,
    };
    assert_eq!(
        error.to_string(),
        "courbe 2 : 2 octets de données pour 4 attendus"
    );
    let json = serde_json::to_string(&error).unwrap();
    assert_eq!(serde_json::from_str::<WaveformError>(&json).unwrap(), error);
}

/// Truncations and flipped bytes of a full instance: errors are fine,
/// panics are not.
#[test]
fn never_panics_on_mutations() {
    let mut obj = twelve_leads(ECG12, "SCPECG", 6);
    let item = obj.get(tags::WAVEFORM_SEQUENCE).unwrap().items().unwrap()[0].clone();
    let mut padded = item.clone();
    padded.put(DataElement::new(
        tags::WAVEFORM_PADDING_VALUE,
        VR::OB,
        PrimitiveValue::from(vec![0x00u8, 0x80]),
    ));
    let audio = GroupSpec {
        interpretation: "MB",
        bits: 8,
        channels: 1,
        samples: 5,
        data: vec![1, 2, 3, 4, 5],
        definitions: None,
        ..GroupSpec::ss(&[], vec![])
    };
    obj.put(seq(tags::WAVEFORM_SEQUENCE, vec![padded, audio.item()]));
    obj.put(seq(
        tags::WAVEFORM_ANNOTATION_SEQUENCE,
        vec![
            annotation(vec![
                code_seq(
                    tags::CONCEPT_NAME_CODE_SEQUENCE,
                    ("10:576", "MDC", "R wave"),
                ),
                channels(&[1, 2, 2]),
                el(tags::TEMPORAL_RANGE_TYPE, VR::CS, "POINT"),
                DataElement::new(
                    tags::REFERENCED_SAMPLE_POSITIONS,
                    VR::UL,
                    PrimitiveValue::from(3u32),
                ),
            ]),
            annotation(vec![el(tags::UNFORMATTED_TEXT_VALUE, VR::ST, "x")]),
        ],
    ));
    let whole = part10(obj, EXPLICIT);
    assert!(decode_waveform(&whole).is_ok());
    for cut in (0..whole.len()).step_by(7) {
        let _ = decode_waveform(&whole[..cut]);
    }
    for at in (128..whole.len()).step_by(3) {
        for mask in [0xFF, 0x80, 0x01] {
            let mut bytes = whole.clone();
            bytes[at] ^= mask;
            if let Ok(doc) = decode_waveform(&bytes) {
                for g in &doc.groups {
                    for c in 0..g.channels.len() {
                        let _ = g.normalized(c);
                    }
                    let _ = to_wav(g);
                }
            }
        }
    }
}

/// ITU-T G.711 expansions of the 256 codes. μ-law: CPython `audioop` and
/// Sun's g711.c (table 2's character signal is the code), copied from the
/// probe of BF-13 (`g711-tables.json`). A-law: table 1's decoder output
/// values × 8 for the character signal before inversion of the even bits
/// (column 6), as DICOM stores it (PS3.3 C.10.9.1.5): `audioop`'s value of
/// the telephone byte `code ^ 0x55`.
const MU_LAW_ITU: [i16; 256] = [
    -32124, -31100, -30076, -29052, -28028, -27004, -25980, -24956, -23932, -22908, -21884, -20860,
    -19836, -18812, -17788, -16764, -15996, -15484, -14972, -14460, -13948, -13436, -12924, -12412,
    -11900, -11388, -10876, -10364, -9852, -9340, -8828, -8316, -7932, -7676, -7420, -7164, -6908,
    -6652, -6396, -6140, -5884, -5628, -5372, -5116, -4860, -4604, -4348, -4092, -3900, -3772,
    -3644, -3516, -3388, -3260, -3132, -3004, -2876, -2748, -2620, -2492, -2364, -2236, -2108,
    -1980, -1884, -1820, -1756, -1692, -1628, -1564, -1500, -1436, -1372, -1308, -1244, -1180,
    -1116, -1052, -988, -924, -876, -844, -812, -780, -748, -716, -684, -652, -620, -588, -556,
    -524, -492, -460, -428, -396, -372, -356, -340, -324, -308, -292, -276, -260, -244, -228, -212,
    -196, -180, -164, -148, -132, -120, -112, -104, -96, -88, -80, -72, -64, -56, -48, -40, -32,
    -24, -16, -8, 0, 32124, 31100, 30076, 29052, 28028, 27004, 25980, 24956, 23932, 22908, 21884,
    20860, 19836, 18812, 17788, 16764, 15996, 15484, 14972, 14460, 13948, 13436, 12924, 12412,
    11900, 11388, 10876, 10364, 9852, 9340, 8828, 8316, 7932, 7676, 7420, 7164, 6908, 6652, 6396,
    6140, 5884, 5628, 5372, 5116, 4860, 4604, 4348, 4092, 3900, 3772, 3644, 3516, 3388, 3260, 3132,
    3004, 2876, 2748, 2620, 2492, 2364, 2236, 2108, 1980, 1884, 1820, 1756, 1692, 1628, 1564, 1500,
    1436, 1372, 1308, 1244, 1180, 1116, 1052, 988, 924, 876, 844, 812, 780, 748, 716, 684, 652,
    620, 588, 556, 524, 492, 460, 428, 396, 372, 356, 340, 324, 308, 292, 276, 260, 244, 228, 212,
    196, 180, 164, 148, 132, 120, 112, 104, 96, 88, 80, 72, 64, 56, 48, 40, 32, 24, 16, 8, 0,
];
const A_LAW_ITU: [i16; 256] = [
    -8, -24, -40, -56, -72, -88, -104, -120, -136, -152, -168, -184, -200, -216, -232, -248, -264,
    -280, -296, -312, -328, -344, -360, -376, -392, -408, -424, -440, -456, -472, -488, -504, -528,
    -560, -592, -624, -656, -688, -720, -752, -784, -816, -848, -880, -912, -944, -976, -1008,
    -1056, -1120, -1184, -1248, -1312, -1376, -1440, -1504, -1568, -1632, -1696, -1760, -1824,
    -1888, -1952, -2016, -2112, -2240, -2368, -2496, -2624, -2752, -2880, -3008, -3136, -3264,
    -3392, -3520, -3648, -3776, -3904, -4032, -4224, -4480, -4736, -4992, -5248, -5504, -5760,
    -6016, -6272, -6528, -6784, -7040, -7296, -7552, -7808, -8064, -8448, -8960, -9472, -9984,
    -10496, -11008, -11520, -12032, -12544, -13056, -13568, -14080, -14592, -15104, -15616, -16128,
    -16896, -17920, -18944, -19968, -20992, -22016, -23040, -24064, -25088, -26112, -27136, -28160,
    -29184, -30208, -31232, -32256, 8, 24, 40, 56, 72, 88, 104, 120, 136, 152, 168, 184, 200, 216,
    232, 248, 264, 280, 296, 312, 328, 344, 360, 376, 392, 408, 424, 440, 456, 472, 488, 504, 528,
    560, 592, 624, 656, 688, 720, 752, 784, 816, 848, 880, 912, 944, 976, 1008, 1056, 1120, 1184,
    1248, 1312, 1376, 1440, 1504, 1568, 1632, 1696, 1760, 1824, 1888, 1952, 2016, 2112, 2240, 2368,
    2496, 2624, 2752, 2880, 3008, 3136, 3264, 3392, 3520, 3648, 3776, 3904, 4032, 4224, 4480, 4736,
    4992, 5248, 5504, 5760, 6016, 6272, 6528, 6784, 7040, 7296, 7552, 7808, 8064, 8448, 8960, 9472,
    9984, 10496, 11008, 11520, 12032, 12544, 13056, 13568, 14080, 14592, 15104, 15616, 16128,
    16896, 17920, 18944, 19968, 20992, 22016, 23040, 24064, 25088, 26112, 27136, 28160, 29184,
    30208, 31232, 32256,
];

#[test]
fn g711_encoders_invert_the_expansion() {
    for code in 0..=255u8 {
        let linear = g711::mu_law(code);
        assert_eq!(
            g711::mu_law(g711::encode_mu_law(linear)),
            linear,
            "μ {code}"
        );
        let linear = g711::a_law(code);
        assert_eq!(g711::a_law(g711::encode_a_law(linear)), linear, "A {code}");
    }
    // Clipped at the ends, nearest step in between.
    assert_eq!(g711::encode_mu_law(i16::MAX), 0x80);
    assert_eq!(g711::encode_mu_law(i16::MIN), 0x00);
    assert_eq!(g711::encode_a_law(i16::MAX), 0xff);
    assert_eq!(g711::encode_a_law(i16::MIN), 0x7f);
    for linear in (-32768i32..32768).step_by(7) {
        let linear = linear as i16;
        let back = i32::from(g711::mu_law(g711::encode_mu_law(linear)));
        // Within one quantisation step (1/16 of the magnitude, 16 near 0).
        let step = i32::from(linear).abs() / 16 + 16;
        assert!(
            (back - i32::from(linear)).abs() <= step,
            "μ {linear} → {back}"
        );
        let back = i32::from(g711::a_law(g711::encode_a_law(linear)));
        assert!(
            (back - i32::from(linear)).abs() <= step,
            "A {linear} → {back}"
        );
    }
}

#[test]
fn written_waveforms_read_back() {
    let lead = |label: &str, n: u16, samples: Vec<i64>| ChannelToWrite {
        label: Some(label.into()),
        source: Some(Code::new(&format!("2:{n}"), "MDC", label)),
        sensitivity: Some((2.5, Code::new("uV", "UCUM", "microvolt"))),
        correction: Some(1.0),
        baseline: Some(0.0),
        filters: Filters {
            low_hz: Some(0.05),
            high_hz: Some(150.0),
            notch_hz: Some(50.0),
        },
        samples,
        ..ChannelToWrite::default()
    };
    let rhythm = GroupToWrite {
        label: Some("RHYTHM".into()),
        originality: Originality::Original,
        sampling_hz: 500.0,
        interpretation: SampleInterpretation::Ss,
        time_offset_ms: Some(0.0),
        channels: vec![
            lead("I", 1, vec![0, 4, -8]),
            lead("II", 2, vec![2, -32768, 32767]),
        ],
    };
    let voice = GroupToWrite {
        label: None,
        originality: Originality::Original,
        sampling_hz: 8000.0,
        interpretation: SampleInterpretation::Mb,
        time_offset_ms: None,
        channels: vec![ChannelToWrite {
            samples: vec![0x80, 0x00, 0xff],
            ..ChannelToWrite::default()
        }],
    };
    let annotations = vec![
        WaveformAnnotation {
            content: AnnotationContent::Numeric {
                name: Code::new("2:15872", "MDC", "PR interval global"),
                value: 160.0,
                units: Some(Code::new("ms", "UCUM", "millisecond")),
            },
            channels: vec![(1, 0)],
            range_type: None,
            reference: None,
            group_number: None,
        },
        WaveformAnnotation {
            content: AnnotationContent::Concept(Code::new("10:576", "MDC", "R wave")),
            channels: vec![(1, 2)],
            range_type: Some(TemporalRangeType::Point),
            reference: Some(TemporalReference::SamplePositions(vec![2])),
            group_number: Some(1),
        },
        WaveformAnnotation {
            content: AnnotationContent::Text("Rythme sinusal".into()),
            channels: vec![(1, 0)],
            range_type: None,
            reference: None,
            group_number: None,
        },
    ];
    let mut obj = instance(ECG12, "ECG", &[]);
    for e in waveform_elements(&[rhythm.clone(), voice], &annotations).unwrap() {
        obj.put(e);
    }
    let doc = decode(obj);
    assert_eq!(doc.groups.len(), 2);
    let g = &doc.groups[0];
    assert_eq!(
        (g.samples, g.sampling_hz, g.label.as_deref()),
        (3, 500.0, Some("RHYTHM"))
    );
    assert_eq!(g.channels[0].values, [0.0, 10.0, -20.0]);
    assert_eq!(g.channels[1].values, [5.0, -81920.0, 81917.5]);
    assert_eq!(g.channels[1].filters.notch_hz, Some(50.0));
    assert_eq!(g.channels[1].source, Some(Code::new("2:2", "MDC", "II")));
    assert_eq!(doc.groups[1].channels[0].values, [32124.0, -32124.0, 0.0]);
    assert_eq!(doc.annotations, annotations);
    // Out of range and uneven channels are refused.
    let mut wide = rhythm.clone();
    wide.channels[0].samples[0] = 40000;
    assert!(matches!(
        waveform_elements(&[wide], &[]),
        Err(WaveformEncodeError::OutOfRange { value: 40000, .. })
    ));
    let mut uneven = rhythm;
    uneven.channels[0].samples.pop();
    assert_eq!(
        waveform_elements(&[uneven], &[]).unwrap_err(),
        WaveformEncodeError::UnevenChannels(0)
    );
}
