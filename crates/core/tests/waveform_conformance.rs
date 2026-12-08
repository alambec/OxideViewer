//! The real waveform samples of `scripts/waveform-samples.sh` (BF-13): nine 12-lead ECGs of
//! Mortara, GE and two converters, and a Basic Voice sound, read by `core::waveform` and laid out
//! by `core::ecg`. `OXIDEVIEWER_CONFORMANCE=target/conformance cargo test -p oxideviewer-core --
//! --ignored waveform_conformance` (skipped without the folder). The values themselves are
//! compared with pydicom by `scripts/check-highdicom.sh --waveform`.

use std::path::PathBuf;

use oxideviewer_core::ecg::{
    EcgLayout, EcgScale, Lead, LeadMap, device_measurements, device_texts, ecg_page, marks,
};
use oxideviewer_core::waveform::{WaveformKind, WaveformNote, decode_waveform};

/// File, kind, groups, global measurements, marks, statements, the largest departure from
/// Einthoven's III = II − I in LSB of the shown group.
struct Expected {
    file: &'static str,
    kind: WaveformKind,
    groups: usize,
    measurements: usize,
    marks: usize,
    texts: usize,
    einthoven_lsb: f64,
}

const fn ecg(
    file: &'static str,
    groups: usize,
    measurements: usize,
    marks: usize,
    texts: usize,
    einthoven_lsb: f64,
) -> Expected {
    Expected {
        file,
        kind: WaveformKind::Ecg,
        groups,
        measurements,
        marks,
        texts,
        einthoven_lsb,
    }
}

const EXPECTED: [Expected; 10] = [
    // Mortara el250 (pydicom's waveform_ecg.dcm): 9 measurements, 66 points, 2 statements.
    ecg("ohif/anonymous_ecg.dcm", 2, 9, 66, 2, 0.5),
    // MDC terms; the PR, QRS and QT of the median as SEGMENTs on group 2.
    ecg("ecg2dcm/synthetic_muse.dcm", 2, 6, 4, 0, 0.5),
    ecg("ecg2dcm/guangxi_teaching_sinus_rhythm.dcm", 2, 6, 4, 0, 0.5),
    // Mortara ELI250: axes in « ms », the T axis named « QRS Axis » (W7).
    ecg("cabolabs/Example.dcm", 2, 7, 5, 0, 0.5),
    // A hemodynamic class holding a 12-lead ECG (W4); its heart rate on (1, 1) is a mark.
    ecg("arturrod/test_ecg.dcm", 1, 0, 1, 0, 0.5),
    // The ELI250 as ECGToolkit rewrites it: Implicit VR, padding 0 (W3), 96 empty annotations.
    ecg("ecgtoolkit/Example.dcm", 2, 7, 5, 0, 0.5),
    // GE exercise test: its limb leads are filtered apart (120 µV off Einthoven).
    ecg("dicomux/waveform.dcm", 1, 0, 0, 0, 24.0),
    ecg("ecg-from-dicom/example-DICOM1.dcm", 2, 0, 0, 0, 0.5),
    // GE MAC55: 8 statements, the ventricular rate last.
    ecg("ecg-from-dicom/example-DICOM2.dcm", 2, 8, 0, 8, 2.0),
    Expected {
        file: "weasis/audio.dcm",
        kind: WaveformKind::Audio,
        groups: 1,
        measurements: 0,
        marks: 0,
        texts: 0,
        einthoven_lsb: 0.0,
    },
];

fn conformance_dir() -> PathBuf {
    std::env::var_os("OXIDEVIEWER_CONFORMANCE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("../../target/conformance"))
        .join("waveform")
}

#[test]
#[ignore = "needs the samples of scripts/waveform-samples.sh"]
fn waveform_conformance() {
    let root = conformance_dir();
    if !root.is_dir() {
        eprintln!(
            "{}: absent, run scripts/waveform-samples.sh; skipped",
            root.display()
        );
        return;
    }
    let mut failures = Vec::new();
    for e in &EXPECTED {
        let bytes = std::fs::read(root.join(e.file)).expect("downloaded sample");
        let doc = match decode_waveform(&bytes) {
            Ok(doc) => doc,
            Err(err) => {
                failures.push(format!("{}: {err}", e.file));
                continue;
            }
        };
        let found = (
            doc.kind,
            doc.groups.len(),
            device_measurements(&doc).len(),
            marks(&doc).len(),
            device_texts(&doc).len(),
        );
        if found != (e.kind, e.groups, e.measurements, e.marks, e.texts) {
            failures.push(format!("{}: {found:?}", e.file));
        }
        if e.kind != WaveformKind::Ecg {
            if !doc
                .notes
                .contains(&WaveformNote::NoChannelDefinitions { group: 0 })
            {
                failures.push(format!("{}: notes {:?}", e.file, doc.notes));
            }
            continue;
        }
        let g = &doc.groups[doc.display_group().unwrap()];
        let map = LeadMap::of(g);
        if !map.is_complete() {
            failures.push(format!("{}: leads {:?}", e.file, map.standard));
            continue;
        }
        let page = ecg_page(
            g,
            &map,
            EcgLayout::ThreeByFour,
            None,
            EcgScale::default(),
            0.0,
        );
        if page.fell_back || page.panels.len() != 13 {
            failures.push(format!("{}: page {:?}", e.file, page.shown));
        }
        let v = |lead| &g.channels[map.channel(lead).unwrap()];
        let lsb = v(Lead::I).sensitivity.unwrap_or(1.0) * v(Lead::I).correction;
        let worst = (0..g.samples)
            .map(|i| {
                f64::from(v(Lead::III).values[i] - (v(Lead::II).values[i] - v(Lead::I).values[i]))
                    .abs()
            })
            .filter(|d| d.is_finite())
            .fold(0.0, f64::max)
            / lsb;
        if worst > e.einthoven_lsb + 1e-3 {
            failures.push(format!("{}: III − (II − I) up to {worst} LSB", e.file));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
