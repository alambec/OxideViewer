//! Tests of the ECG layout, on groups and documents built in memory.

use super::*;
use crate::waveform::{
    AnnotationContent, Channel, Filters, MultiplexGroup, Originality, SampleInterpretation,
    TemporalRangeType, TemporalReference, WaveformAnnotation, WaveformDocument, WaveformKind,
};

fn uv() -> Code {
    Code::new("uV", "UCUM", "microvolt")
}

fn channel(label: Option<&str>, source: Option<Code>, values: Vec<f32>) -> Channel {
    Channel {
        label: label.map(str::to_owned),
        source,
        status: Vec::new(),
        units: Some(uv()),
        sensitivity: Some(2.5),
        correction: 1.0,
        baseline: 0.0,
        offset_s: 0.0,
        filters: Filters::default(),
        values,
    }
}

fn group(channels: Vec<Channel>, sampling_hz: f64) -> MultiplexGroup {
    let samples = channels.first().map_or(0, |c| c.values.len());
    MultiplexGroup {
        label: Some("RHYTHM".into()),
        originality: Some(Originality::Original),
        time_offset_ms: 0.0,
        trigger_time_offset_ms: None,
        trigger_sample_position: None,
        sampling_hz,
        samples,
        interpretation: SampleInterpretation::Ss,
        median: false,
        channels,
    }
}

const MDC: [(&str, &str); 12] = [
    ("I", "2:1"),
    ("II", "2:2"),
    ("III", "2:61"),
    ("aVR", "2:62"),
    ("aVL", "2:63"),
    ("aVF", "2:64"),
    ("V1", "2:3"),
    ("V2", "2:4"),
    ("V3", "2:5"),
    ("V4", "2:6"),
    ("V5", "2:7"),
    ("V6", "2:8"),
];

/// Twelve MDC leads in the file order `order` (indices of `MDC`), 10 s at
/// 500 Hz, channel k holding the value k + 1 µV.
fn twelve(order: &[usize]) -> MultiplexGroup {
    let channels = order
        .iter()
        .map(|&k| {
            let (name, code) = MDC[k];
            channel(
                Some(name),
                Some(Code::new(code, "MDC", name)),
                vec![(k + 1) as f32; 5000],
            )
        })
        .collect();
    group(channels, 500.0)
}

fn doc(groups: Vec<MultiplexGroup>, annotations: Vec<WaveformAnnotation>) -> WaveformDocument {
    WaveformDocument {
        sop_uid: "1.2.3".into(),
        sop_class: "1.2.840.10008.5.1.4.1.1.9.1.1".into(),
        class: None,
        series_uid: "1.2".into(),
        modality: "ECG".into(),
        kind: WaveformKind::Ecg,
        patient_name: None,
        patient_id: None,
        instance_number: Some(1),
        manufacturer: None,
        model: None,
        acquisition_datetime: None,
        content_date: None,
        content_time: None,
        display_scale_mm_s: None,
        groups,
        annotations,
        acquisition: Vec::new(),
        notes: Vec::new(),
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn recognises_mdc_and_scpecg_leads() {
    for (k, (name, code)) in MDC.iter().enumerate() {
        let n = code.strip_prefix("2:").unwrap();
        let lead = Lead::ALL[k];
        assert_eq!(lead.name(), *name);
        assert_eq!(
            lead_of_code(&Code::new(code, "MDC", "x")),
            Some((lead, false)),
            "{code}"
        );
        let scp = format!("5.6.3-9-{n}");
        assert_eq!(
            lead_of_code(&Code::new(&scp, "SCPECG", "x")),
            Some((lead, false)),
            "{scp}"
        );
    }
    // The trap of PS3.16-2011: 2:3 is V1, III is 2:61.
    assert_eq!(
        lead_of_code(&Code::new("2:3", "MDC", "Lead V1")),
        Some((Lead::V1, false))
    );
    // Derived leads go to the same place, marked.
    for (code, lead) in [
        ("2:31", Lead::I),
        ("2:32", Lead::II),
        ("2:111", Lead::III),
        ("2:112", Lead::Avr),
        ("2:113", Lead::Avl),
        ("2:114", Lead::Avf),
        ("2:33", Lead::V1),
        ("2:38", Lead::V6),
    ] {
        assert_eq!(
            lead_of_code(&Code::new(code, "MDC", "x")),
            Some((lead, true)),
            "{code}"
        );
    }
    // SCP-ECG 31 to 60 and 79 to 85 are calibration channels, not leads.
    assert_eq!(
        lead_of_code(&Code::new("5.6.3-9-31", "SCPECG", "I-cal")),
        None
    );
    assert!(is_calibration_code(&Code::new(
        "5.6.3-9-31",
        "SCPECG",
        "I-cal"
    )));
    assert!(is_calibration_code(&Code::new("5.6.3-9-85", "SCPECG", "x")));
    assert!(!is_calibration_code(&Code::new(
        "2:31",
        "MDC",
        "Derived Lead I"
    )));
    // Other CID 3001 leads are leads, but not of the twelve.
    assert_eq!(lead_of_code(&Code::new("2:9", "MDC", "Lead V7")), None);
    assert_eq!(lead_of_code(&Code::new("2:1", "SCT", "x")), None);
    assert_eq!(lead_of_code(&Code::new("2:x", "MDC", "x")), None);
}

#[test]
fn falls_back_on_labels_then_meanings() {
    let unknown = |meaning: &str| Some(Code::new("999", "99LOCAL", meaning));
    let g = group(
        vec![
            // A label, whatever the code says it is not.
            channel(Some("Lead II"), unknown("?"), vec![0.0]),
            // No label: the meaning, as Mortara writes it.
            channel(None, unknown("Lead I (Einthoven)"), vec![0.0]),
            // The MDC meaning.
            channel(None, unknown("aVR, augmented voltage, right"), vec![0.0]),
            // A recognised code wins over a label.
            channel(
                Some("V6"),
                Some(Code::new("5.6.3-9-3", "SCPECG", "Lead V1")),
                vec![0.0],
            ),
            channel(Some("Pleth"), unknown("Plethysmogram"), vec![0.0]),
            channel(
                None,
                Some(Code::new("5.6.3-9-31", "SCPECG", "I-cal")),
                vec![0.0],
            ),
            channel(None, unknown("Derived Lead III"), vec![0.0]),
            channel(None, None, vec![0.0]),
        ],
        500.0,
    );
    let map = LeadMap::of(&g);
    let lead = |c: usize| map.channels[c].lead;
    assert_eq!(lead(0), Some(Lead::II));
    assert_eq!(map.channels[0].source, Some(LeadSource::Label));
    assert_eq!(lead(1), Some(Lead::I));
    assert_eq!(map.channels[1].source, Some(LeadSource::Meaning));
    assert_eq!(lead(2), Some(Lead::Avr));
    assert_eq!(lead(3), Some(Lead::V1));
    assert_eq!(map.channels[3].source, Some(LeadSource::Code));
    assert_eq!(lead(4), None);
    assert_eq!(map.channels[4].name.as_deref(), Some("Pleth"));
    assert!(map.channels[5].calibration);
    assert_eq!(lead(5), None);
    assert_eq!(lead(6), Some(Lead::III));
    assert!(map.channels[6].derived);
    assert_eq!(map.channels[7].name, None);
    // Calibration channels are not shown.
    assert!(!map.order.contains(&5));
    assert_eq!(map.order, [1, 0, 6, 2, 3, 4, 7]);
    // A standard name for the recognised leads.
    assert_eq!(map.channels[1].name.as_deref(), Some("I"));
    assert_eq!(map.name(2), Some("aVR"));
}

#[test]
fn lead_iii_written_as_2_3_follows_its_meaning() {
    // PS3.16-2011 gave 2:3 to Lead III and to Lead V1: a producer of that
    // edition writes both, the meaning tells them apart.
    let g = group(
        vec![
            channel(None, Some(Code::new("2:3", "MDC", "Lead III")), vec![0.0]),
            channel(None, Some(Code::new("2:3", "MDC", "Lead V1")), vec![0.0]),
        ],
        500.0,
    );
    let map = LeadMap::of(&g);
    assert_eq!(map.channels[0].lead, Some(Lead::III));
    assert_eq!(map.channels[0].source, Some(LeadSource::Meaning));
    assert_eq!(map.channels[1].lead, Some(Lead::V1));
}

#[test]
fn orders_the_twelve_standard_leads() {
    // Stored V6 … I, then a 13th channel.
    let mut g = twelve(&[11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0]);
    g.channels.push(channel(
        Some("V7"),
        Some(Code::new("2:9", "MDC", "Lead V7")),
        vec![0.0; 5000],
    ));
    let map = LeadMap::of(&g);
    assert!(map.is_complete());
    assert_eq!(map.order, [11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0, 12]);
    assert_eq!(map.channel(Lead::I), Some(11));
    assert_eq!(map.channel(Lead::V6), Some(0));
    assert_eq!(map.name(12), Some("V7"));
    // A duplicate goes after the standard leads.
    let mut g = twelve(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    g.channels.insert(
        0,
        channel(
            Some("II"),
            Some(Code::new("2:2", "MDC", "Lead II")),
            vec![0.0; 5000],
        ),
    );
    let map = LeadMap::of(&g);
    assert_eq!(map.channel(Lead::II), Some(0));
    assert_eq!(map.order[..2], [1, 0]);
    assert_eq!(*map.order.last().unwrap(), 2);
}

#[test]
fn layout_3x4_plus_rhythm_windows() {
    let g = twelve(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    let map = LeadMap::of(&g);
    let scale = EcgScale::default();
    let page = ecg_page(&g, &map, EcgLayout::ThreeByFour, None, scale, 0.0);
    assert_eq!(page.shown, EcgLayout::ThreeByFour);
    assert!(!page.fell_back);
    assert_eq!(page.panels.len(), 13);
    assert_eq!(page.rows, 4);
    // Columns: (I, II, III), (aVR, aVL, aVF), (V1–V3), (V4–V6), 2.5 s each.
    for (column, leads) in [
        [Lead::I, Lead::II, Lead::III],
        [Lead::Avr, Lead::Avl, Lead::Avf],
        [Lead::V1, Lead::V2, Lead::V3],
        [Lead::V4, Lead::V5, Lead::V6],
    ]
    .iter()
    .enumerate()
    {
        for (row, lead) in leads.iter().enumerate() {
            let p = page
                .panels
                .iter()
                .find(|p| p.lead == Some(*lead) && !p.rhythm)
                .unwrap();
            assert_eq!((p.row, p.column), (row, column), "{lead:?}");
            assert!(close(p.start_s, 2.5 * column as f64));
            assert!(close(p.end_s, 2.5 * (column + 1) as f64));
            assert!(close(p.width_mm, 62.5));
            assert!(close(p.x_mm, page.margin_mm + 62.5 * column as f64));
        }
    }
    // The rhythm strip: II over 10 s, on the fourth row.
    let rhythm = page.panels.iter().find(|p| p.rhythm).unwrap();
    assert_eq!((rhythm.lead, rhythm.row), (Some(Lead::II), 3));
    assert!(close(rhythm.start_s, 0.0) && close(rhythm.end_s, 10.0));
    assert!(close(rhythm.width_mm, 250.0));
    assert!(close(page.width_mm, page.margin_mm + 250.0));
    // Rows of 3 mV at 10 mm/mV, the baseline below the middle.
    assert!(close(page.height_mm, 120.0));
    assert!(close(rhythm.y_mm, 90.0) && close(rhythm.height_mm, 30.0));
    assert!(close(rhythm.baseline_mm, 90.0 + 18.0));
    // One calibration pulse at the start of each row.
    assert_eq!(page.pulses.len(), 4);
    // A chosen rhythm lead, and a page further on.
    let v5 = map.channel(Lead::V5);
    let page = ecg_page(&g, &map, EcgLayout::ThreeByFour, v5, scale, 3.0);
    let rhythm = page.panels.iter().find(|p| p.rhythm).unwrap();
    assert_eq!(rhythm.lead, Some(Lead::V5));
    // 10 s of recording: the page cannot start after 0.
    assert!(close(page.start_s, 0.0));
    // 6x2 and 12x1.
    let page = ecg_page(&g, &map, EcgLayout::SixByTwo, None, scale, 0.0);
    assert_eq!((page.rows, page.panels.len()), (6, 12));
    let v1 = page
        .panels
        .iter()
        .find(|p| p.lead == Some(Lead::V1))
        .unwrap();
    assert_eq!((v1.row, v1.column), (0, 1));
    assert!(close(v1.start_s, 5.0) && close(v1.end_s, 10.0));
    let page = ecg_page(&g, &map, EcgLayout::TwelveByOne, None, scale, 0.0);
    assert_eq!((page.rows, page.panels.len()), (12, 12));
    assert!(page.panels.iter().all(|p| close(p.end_s - p.start_s, 10.0)));
    assert_eq!(page.panels[2].lead, Some(Lead::III));
    let page = ecg_page(&g, &map, EcgLayout::Single(7), None, scale, 0.0);
    assert_eq!(page.panels.len(), 1);
    assert_eq!(page.panels[0].lead, Some(Lead::V2));
    // Layout keys of `ecg-layout`.
    for layout in [
        EcgLayout::ThreeByFour,
        EcgLayout::SixByTwo,
        EcgLayout::TwelveByOne,
        EcgLayout::Single(3),
    ] {
        assert_eq!(EcgLayout::parse(&layout.key()), Some(layout));
    }
    assert_eq!(EcgLayout::ThreeByFour.key(), "3x4+1");
    assert_eq!(EcgLayout::parse("4x3"), None);
}

#[test]
fn layout_falls_back_without_standard_leads() {
    // Three leads only.
    let g = twelve(&[1, 0, 6]);
    let map = LeadMap::of(&g);
    assert!(!map.is_complete());
    for layout in [EcgLayout::ThreeByFour, EcgLayout::SixByTwo] {
        let page = ecg_page(&g, &map, layout, None, EcgScale::default(), 0.0);
        assert_eq!(page.shown, EcgLayout::TwelveByOne);
        assert!(page.fell_back);
        assert_eq!(page.rows, 3);
        let leads: Vec<_> = page.panels.iter().map(|p| p.lead).collect();
        assert_eq!(leads, [Some(Lead::I), Some(Lead::II), Some(Lead::V1)]);
    }
    // A longer recording scrolls: the page starts where asked, clamped.
    let mut g = twelve(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    for c in &mut g.channels {
        c.values = vec![0.0; 15000];
    }
    g.samples = 15000;
    let map = LeadMap::of(&g);
    assert!(close(max_start_s(&g), 20.0));
    let page = ecg_page(
        &g,
        &map,
        EcgLayout::ThreeByFour,
        None,
        EcgScale::default(),
        25.0,
    );
    assert!(close(page.start_s, 20.0));
    let first = page
        .panels
        .iter()
        .find(|p| p.lead == Some(Lead::I))
        .unwrap();
    assert!(close(first.start_s, 20.0) && close(first.end_s, 22.5));
    assert!(close(scroll_start(&g, 19.5, 1.0), 20.0));
    assert!(close(scroll_start(&g, 0.5, -1.0), 0.0));
}

#[test]
fn paper_scale_at_25_mm_per_s_and_10_mm_per_mv() {
    let scale = EcgScale::default();
    assert_eq!(
        (scale.speed_mm_s, scale.gain_mm_mv, scale.zoom),
        (25.0, 10.0, 1.0)
    );
    // 96 CSS px per inch.
    assert!(close(PX_PER_MM, 96.0 / 25.4));
    assert!(close(scale.px_per_mm(), 3.779_527_559_055_118));
    assert!(close(scale.px_per_s(), 25.0 * PX_PER_MM));
    assert!(close(scale.px_per_mv(), 10.0 * PX_PER_MM));
    // Small squares of 1 mm = 0.04 s and 0.1 mV, large ones of 5 mm.
    assert!(close(SMALL_SQUARE_MM / scale.speed_mm_s, 0.04));
    assert!(close(SMALL_SQUARE_MM / scale.gain_mm_mv, 0.1));
    assert!(close(LARGE_SQUARE_MM / scale.speed_mm_s, 0.2));
    let zoomed = EcgScale {
        speed_mm_s: 50.0,
        gain_mm_mv: 20.0,
        zoom: 2.0,
    };
    assert!(close(zoomed.px_per_s(), 50.0 * PX_PER_MM * 2.0));
    assert!(close(zoomed.px_per_mv(), 20.0 * PX_PER_MM * 2.0));
    // The grid of a page: every millimetre, every fifth one major.
    let g = twelve(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    let map = LeadMap::of(&g);
    let page = ecg_page(&g, &map, EcgLayout::ThreeByFour, None, scale, 0.0);
    let grid = page.grid();
    let columns = (page.width_mm.floor() as usize) + 1;
    assert_eq!(grid.vertical.len(), columns);
    assert!(grid.vertical[5].1 && !grid.vertical[4].1);
    assert!(close(grid.vertical[5].0, 5.0 * PX_PER_MM));
    assert_eq!(grid.horizontal.len(), 121);
    // A panel maps time and millivolts to pixels and back.
    let ii = page
        .panels
        .iter()
        .find(|p| p.lead == Some(Lead::II) && !p.rhythm)
        .unwrap();
    let [x, y] = page.point_px(ii, 1.0, 1.0);
    assert!(close(x, (page.margin_mm + 25.0) * PX_PER_MM));
    assert!(close(y, (ii.baseline_mm - 10.0) * PX_PER_MM));
    let (t, mv) = page.value_at(ii, x, y);
    assert!(close(t, 1.0) && close(mv, 1.0));
    assert_eq!(
        page.panel_at(x, y),
        page.panels.iter().position(|p| std::ptr::eq(p, ii))
    );
}

#[test]
fn calibration_pulse_is_1_mv_200_ms() {
    for (speed, gain) in [(25.0, 10.0), (50.0, 5.0), (25.0, 20.0)] {
        let scale = EcgScale {
            speed_mm_s: speed,
            gain_mm_mv: gain,
            zoom: 1.5,
        };
        let g = twelve(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
        let page = ecg_page(
            &g,
            &LeadMap::of(&g),
            EcgLayout::ThreeByFour,
            None,
            scale,
            0.0,
        );
        let row = &page.panels[0];
        let pulse = &page.pulses[0];
        assert!(close(pulse.baseline_mm, row.baseline_mm));
        // The pulse as a signal, drawn through the tracings' mapping.
        let signal = calibration_signal();
        let top = signal.iter().map(|p| p[1]).fold(f64::MIN, f64::max);
        assert!(close(top, CALIBRATION_MV));
        let points = page.pulse_px(pulse);
        let ys: Vec<f64> = points.iter().map(|p| p[1]).collect();
        let height = ys.iter().cloned().fold(f64::MIN, f64::max)
            - ys.iter().cloned().fold(f64::MAX, f64::min);
        assert!(close(height, gain * PX_PER_MM * 1.5), "{height}");
        // The plateau lasts 200 ms.
        let high: Vec<f64> = points
            .iter()
            .filter(|p| close(p[1], ys.iter().cloned().fold(f64::MAX, f64::min)))
            .map(|p| p[0])
            .collect();
        let width = high.iter().cloned().fold(f64::MIN, f64::max)
            - high.iter().cloned().fold(f64::MAX, f64::min);
        assert!(close(width, 0.2 * speed * PX_PER_MM * 1.5), "{width}");
        // Inside the left margin.
        let left = points.iter().map(|p| p[0]).fold(f64::MAX, f64::min);
        let right = points.iter().map(|p| p[0]).fold(f64::MIN, f64::max);
        assert!(left >= 0.0 && right <= page.margin_mm * PX_PER_MM * 1.5 + 1e-9);
    }
}

#[test]
fn decimation_keeps_the_peaks() {
    // 1000 samples into 100 columns: 10 samples per pixel.
    let mut values = vec![0.0f32; 1000];
    values[537] = 1.5;
    values[538] = -0.25;
    values[100] = f32::NAN;
    for v in &mut values[900..910] {
        *v = f32::NAN;
    }
    let columns = decimate(&values, 100);
    assert_eq!(columns.len(), 100);
    assert_eq!(columns[53], Some((-0.25, 1.5)));
    assert_eq!(columns[10], Some((0.0, 0.0)));
    assert_eq!(columns[90], None);
    assert_eq!(columns[0], Some((0.0, 0.0)));
    // Fewer samples than columns: one sample per column, the rest empty.
    let few = decimate(&[1.0, 2.0], 4);
    assert_eq!(few.iter().flatten().count(), 2);
    assert!(decimate(&[], 10).iter().all(Option::is_none));
    assert!(decimate(&values, 0).is_empty());
    // A trace keeps the R peak of a 1 px-per-10-samples tracing.
    let mut g = twelve(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    g.channels[1].values.fill(0.0);
    g.channels[1].values[1234] = 1500.0; // µV
    let map = LeadMap::of(&g);
    let scale = EcgScale {
        speed_mm_s: 25.0,
        gain_mm_mv: 10.0,
        zoom: 50.0 / (25.0 * PX_PER_MM), // 50 px per s: 10 samples per px
    };
    let page = ecg_page(&g, &map, EcgLayout::TwelveByOne, None, scale, 0.0);
    let ii = &page.panels[1];
    let lines = page.trace(ii, &g);
    let highest = lines
        .iter()
        .flatten()
        .map(|p| p[1])
        .fold(f64::MAX, f64::min);
    let [_, peak] = page.point_px(ii, 0.0, 1.5);
    assert!(close(highest, peak), "{highest} {peak}");
    // At most two points per pixel column.
    let points: usize = lines.iter().map(Vec::len).sum();
    assert!(points <= 2 * (ii.width_mm * page.scale.px_per_mm()).ceil() as usize + 2);
    // Without decimation each sample is a point, gaps break the line.
    g.channels[0].values[10] = f32::NAN;
    let fine = EcgScale {
        zoom: 6.0,
        ..EcgScale::default()
    };
    let page = ecg_page(&g, &map, EcgLayout::TwelveByOne, None, fine, 0.0);
    let lines = page.trace(&page.panels[0], &g);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].len(), 10);
}

#[test]
fn caliper_interval_rate_and_amplitude() {
    let caliper = Caliper {
        channel: 1,
        rhythm: false,
        start: CaliperPoint { t_s: 1.2, mv: 0.1 },
        end: CaliperPoint { t_s: 2.0, mv: 1.6 },
    };
    assert!(close(caliper.interval_ms(), 800.0));
    assert!(close(caliper.rate_bpm().unwrap(), 75.0));
    assert!(close(caliper.amplitude_mv(), 1.5));
    let reversed = Caliper {
        start: caliper.end,
        end: caliper.start,
        ..caliper
    };
    assert!(close(reversed.interval_ms(), 800.0));
    assert!(close(reversed.amplitude_mv(), -1.5));
    let flat = Caliper {
        end: caliper.start,
        ..caliper
    };
    assert_eq!(flat.rate_bpm(), None);
    // On a page: placed by its pixels, found back by its handles.
    let mut g = twelve(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    g.channels[1].values[600] = 1000.0; // 1 mV at 1.2 s
    let map = LeadMap::of(&g);
    let page = ecg_page(
        &g,
        &map,
        EcgLayout::ThreeByFour,
        None,
        EcgScale::default(),
        0.0,
    );
    let rhythm = page.panels.iter().position(|p| p.rhythm).unwrap();
    let [x0, y0] = page.point_px(&page.panels[rhythm], 1.2, 0.1);
    let [x1, y1] = page.point_px(&page.panels[rhythm], 2.0, 1.6);
    let placed = page.caliper(rhythm, [x0, y0], [x1, y1]);
    assert_eq!((placed.channel, placed.rhythm), (1, true));
    assert!((placed.interval_ms() - 800.0).abs() < 1e-6);
    assert!((placed.amplitude_mv() - 1.5).abs() < 1e-6);
    // The signal under the caliper: from 1 mV down to the 2 µV of channel 2.
    let signal = placed.signal_amplitude_mv(&g).unwrap();
    assert!((signal - (0.002 - 1.0)).abs() < 1e-6, "{signal}");
    let [[a, b], [c, d]] = page.caliper_px(&placed).unwrap();
    assert!(close(a, x0) && close(b, y0) && close(c, x1) && close(d, y1));
    assert_eq!(
        page.hit_caliper(&[caliper, placed], x1 + 2.0, y1 - 1.0, 6.0),
        Some((1, CaliperEnd::End))
    );
    assert_eq!(page.hit_caliper(&[placed], x0 + 50.0, y0, 6.0), None);
    // Moved by a handle, within its panel.
    let moved = page.move_caliper(&placed, CaliperEnd::Start, [-100.0, y0]);
    assert!(close(moved.start.t_s, 0.0));
}

fn numeric(
    code: (&str, &str, &str),
    value: f64,
    unit: &str,
    channels: Vec<(u16, u16)>,
) -> WaveformAnnotation {
    WaveformAnnotation {
        content: AnnotationContent::Numeric {
            name: Code::new(code.0, code.1, code.2),
            value,
            units: Some(Code::new(unit, "UCUM", unit)),
        },
        channels,
        range_type: None,
        reference: None,
        group_number: None,
    }
}

#[test]
fn device_measurements_table() {
    let text = |t: &str| WaveformAnnotation {
        content: AnnotationContent::Text(t.into()),
        channels: vec![(1, 0)],
        range_type: None,
        reference: None,
        group_number: None,
    };
    let r_peak = WaveformAnnotation {
        content: AnnotationContent::Concept(Code::new("D.4.1-R", "SCPECG", "R wave peak")),
        channels: vec![(1, 2)],
        range_type: Some(TemporalRangeType::Point),
        reference: Some(TemporalReference::SamplePositions(vec![501])),
        group_number: None,
    };
    let segment = WaveformAnnotation {
        content: AnnotationContent::Concept(Code::new("10:256", "MDC", "P wave")),
        channels: vec![(2, 0)],
        range_type: Some(TemporalRangeType::Segment),
        reference: Some(TemporalReference::TimeOffsets(vec![0.1, 0.2])),
        group_number: Some(2),
    };
    let annotations = vec![
        numeric(
            ("5.13.5-7", "SCPECG", "PR Interval"),
            160.0,
            "ms",
            vec![(1, 0)],
        ),
        // W7: the ELI250 calls the T axis « QRS Axis », in ms: our name, its unit.
        numeric(
            ("5.10.3-15", "SCPECG", "QRS Axis"),
            42.0,
            "ms",
            vec![(1, 0)],
        ),
        numeric(
            ("2:16016", "MDC", "Ventricular Heart Rate"),
            75.0,
            "{H.B.}/min",
            vec![(1, 0)],
        ),
        numeric(("8867-4", "LN", "Heart rate"), 69.0, "/min", vec![(1, 0)]),
        // Unknown code: the file's meaning.
        numeric(("9999", "99LOCAL", "Mystery"), 3.0, "ms", vec![(1, 0)]),
        // W8: a measurement on one lead is a mark, not a row of the table.
        numeric(
            ("2:15872", "MDC", "PR interval global"),
            158.0,
            "ms",
            vec![(1, 2)],
        ),
        text("RYTHME SINUSAL"),
        text("ECG NORMAL"),
        r_peak,
        segment,
    ];
    let mut median = twelve(&[0, 1]);
    median.samples = 600;
    let d = doc(vec![twelve(&[0, 1]), median], annotations);
    let rows = device_measurements(&d);
    let names: Vec<_> = rows.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "PR interval",
            "T axis",
            "Ventricular heart rate",
            "Heart rate",
            "Mystery"
        ]
    );
    assert_eq!(rows[0].measure, Some(EcgMeasure::Pr));
    assert_eq!(rows[1].measure, Some(EcgMeasure::TAxis));
    assert_eq!(rows[1].units.as_ref().unwrap().value, "ms");
    assert_eq!(rows[4].measure, None);
    assert_eq!(rows[0].value, 160.0);
    assert_eq!(rows[0].annotation, 0);
    assert_eq!(
        device_texts(&d),
        ["RYTHME SINUSAL".to_owned(), "ECG NORMAL".to_owned()]
    );
    // Marks, taken as given (M, C): sample 501 at 500 Hz is t = 1 s on II.
    let marks = marks(&d);
    assert_eq!(marks.len(), 3);
    assert_eq!(marks[0].label, "PR interval = 158 ms");
    assert_eq!(marks[0].times_s, Vec::<f64>::new());
    assert_eq!((marks[1].group, marks[1].channels.clone()), (0, vec![1]));
    assert_eq!(marks[1].times_s, [1.0]);
    assert_eq!(marks[1].label, "R wave peak");
    assert_eq!(marks[2].group, 1);
    assert!(marks[2].channels.is_empty());
    assert_eq!(marks[2].range, Some(TemporalRangeType::Segment));
    assert_eq!(marks[2].times_s, [0.1, 0.2]);
    // Every known code has a name, and each measure is found back by its codes.
    for m in EcgMeasure::ALL {
        assert!(!m.name().is_empty());
        assert!(
            m.codes()
                .iter()
                .all(|(v, s)| EcgMeasure::of_code(&Code::new(v, s, "")) == Some(m))
        );
    }
    assert_eq!(
        EcgMeasure::of_code(&Code::new("2:15876", "MDC", "")),
        Some(EcgMeasure::Qtc)
    );
    assert_eq!(
        EcgMeasure::of_code(&Code::new("5.10.2.5-5", "SCPECG", "")),
        Some(EcgMeasure::Qtc)
    );
}

#[test]
fn csv_has_time_then_leads_in_microvolts() {
    let mut g = twelve(&[1, 0]);
    for c in &mut g.channels {
        c.values.truncate(3);
    }
    g.samples = 3;
    g.channels[0].values = vec![1.25, -2.5, f32::NAN];
    // A channel in mV, and one that is not a voltage.
    g.channels[1].units = Some(Code::new("mV", "UCUM", "millivolt"));
    g.channels[1].values = vec![0.5, 1.0, -0.001];
    g.channels.push(Channel {
        units: Some(Code::new("mm[Hg]", "UCUM", "mmHg")),
        ..channel(Some("=Pression"), None, vec![80.0, 81.5, 82.0])
    });
    let map = LeadMap::of(&g);
    let text = csv(&g, &map);
    let lines: Vec<&str> = text.lines().collect();
    // I first (stored second), then II, then the rest as labelled.
    assert_eq!(lines[0], "Temps (ms);I (µV);II (µV);'=Pression (mm[Hg])");
    assert_eq!(lines[1], "0;500;1.25;80");
    assert_eq!(lines[2], "2;1000;-2.5;81.5");
    assert_eq!(lines[3], "4;-1;;82");
    assert_eq!(lines.len(), 4);
}

#[test]
fn stacked_channels_fit_their_rows() {
    let g = group(
        vec![
            Channel {
                units: Some(Code::new("mm[Hg]", "UCUM", "mmHg")),
                ..channel(Some("Art"), None, vec![80.0, 120.0, 100.0, 80.0])
            },
            channel(Some("Flat"), None, vec![5.0; 4]),
        ],
        2.0,
    );
    let page = stacked_page(&g, 400.0, 100.0, 0.0, 2.0, &[1.0, 1.0]);
    assert_eq!(page.rows.len(), 2);
    let art = &page.rows[0];
    assert_eq!((art.min, art.max), (80.0, 120.0));
    assert!(close(art.y_px, 0.0) && close(page.rows[1].y_px, 100.0));
    // A flat channel gets a range around its value.
    assert!(page.rows[1].min < 5.0 && page.rows[1].max > 5.0);
    // Time across the width, values within the row.
    assert!(close(page.px_per_s, 200.0));
    let lines = page.trace(0, &g);
    let ys: Vec<f64> = lines.iter().flatten().map(|p| p[1]).collect();
    assert!(ys.iter().all(|y| (0.0..=100.0).contains(y)));
    let (t, v) = page.value_at(0, 200.0, page.y_px(0, 100.0));
    assert!(close(t, 1.0) && close(v, 100.0));
    // A gain of 2 halves the range about its centre.
    let page = stacked_page(&g, 400.0, 100.0, 0.0, 2.0, &[2.0, 1.0]);
    assert_eq!((page.rows[0].min, page.rows[0].max), (90.0, 110.0));
    assert_eq!(auto_range(&[f32::NAN]), None);
}

#[test]
fn median_page_shows_every_lead_over_the_beat() {
    let mut beat = twelve(&(0..12).collect::<Vec<_>>());
    for c in &mut beat.channels {
        c.values.truncate(600);
    }
    beat.samples = 600;
    beat.median = true;
    let leads = LeadMap::of(&beat);
    let scale = EcgScale::default();
    let page = median_page(&beat, &leads, scale);
    assert_eq!(page.shown, EcgLayout::ThreeByFour);
    assert!(!page.fell_back);
    assert_eq!((page.rows, page.panels.len(), page.rhythm), (3, 12, None));
    // Every panel holds the whole beat (1.2 s: 30 mm at 25 mm/s).
    for p in &page.panels {
        assert!(close(p.start_s, 0.0) && close(p.end_s, 1.2), "{p:?}");
        assert!(close(p.width_mm, 30.0));
    }
    // Columns a multiple of 5 mm apart, from the margin, in the 3x4 order.
    let names: Vec<_> = page.panels.iter().map(|p| p.lead.unwrap().name()).collect();
    assert_eq!(names[..4], ["I", "II", "III", "aVR"]);
    let xs: Vec<f64> = page.panels.iter().step_by(3).map(|p| p.x_mm).collect();
    assert!(close(xs[0], page.margin_mm));
    for w in xs.windows(2) {
        let pitch = w[1] - w[0];
        assert!(
            pitch >= 30.0 + 5.0 - 1e-9 && close(pitch % 5.0, 0.0),
            "{pitch}"
        );
    }
    assert!(close(page.width_mm, xs[3] + 30.0));
    assert_eq!(page.pulses.len(), 3);
    // The tracings go through the same mapping as the rhythm page.
    let ii = &page.panels[1];
    assert_eq!(ii.lead, Some(Lead::II));
    let y = page.point_px(ii, 0.5, 1.0)[1];
    assert!(close(page.px(ii.baseline_mm) - y, page.px(10.0)));
    assert!(!page.trace(ii, &beat).is_empty());
    // Without the twelve leads: one row per channel.
    let two = group(beat.channels[..2].to_vec(), 500.0);
    let page = median_page(&two, &LeadMap::of(&two), scale);
    assert_eq!(page.shown, EcgLayout::TwelveByOne);
    assert!(page.fell_back);
    assert_eq!((page.rows, page.panels.len()), (2, 2));
    assert!(page.panels.iter().all(|p| close(p.x_mm, page.margin_mm)));
}

#[test]
fn stacked_caliper_hit_and_move() {
    let g = group(
        vec![
            Channel {
                units: Some(Code::new("mm[Hg]", "UCUM", "mmHg")),
                ..channel(Some("Art"), None, vec![80.0, 120.0, 100.0, 80.0])
            },
            channel(Some("Flat"), None, vec![5.0; 4]),
        ],
        2.0,
    );
    let page = stacked_page(&g, 400.0, 100.0, 0.0, 2.0, &[1.0, 1.0]);
    assert_eq!(page.row_at(50.0), Some(0));
    assert_eq!(page.row_at(150.0), Some(1));
    assert_eq!(page.row_at(250.0), None);
    // 1 s and 20 mmHg apart: from (0.5 s, 100) to (1.5 s, 120).
    let c = page.caliper(
        0,
        [100.0, page.y_px(0, 100.0)],
        [300.0, page.y_px(0, 120.0)],
    );
    assert_eq!(c.channel, 0);
    assert!(close(c.interval_ms(), 1000.0));
    assert!(close(c.amplitude_mv(), 20.0));
    let [a, b] = page.caliper_px(&c).unwrap();
    assert!(close(a[0], 100.0) && close(b[0], 300.0));
    // Each end found within the tolerance, the nearest first.
    assert_eq!(
        page.hit_caliper(&[c], b[0] + 3.0, b[1], 6.0),
        Some((0, CaliperEnd::End))
    );
    assert_eq!(page.hit_caliper(&[c], 200.0, b[1], 6.0), None);
    // An end moved past the window stays within it.
    let moved = page.move_caliper(&c, CaliperEnd::End, [900.0, page.y_px(0, 120.0)]);
    assert!(close(moved.end.t_s, 2.0) && close(moved.start.t_s, 0.5));
    // A caliper of a channel not shown has no pixels.
    let other = Caliper { channel: 5, ..c };
    assert_eq!(page.caliper_px(&other), None);
}
