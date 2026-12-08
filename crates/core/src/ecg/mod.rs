//! ECGs on paper (EF-13.2): which channel is which lead, the page of a
//! layout in millimetres, its pixels at a speed, a gain and a zoom, the
//! calibration pulse, min/max decimation, calipers, the device's
//! measurements, marks and statements, the CSV export; and the stacked
//! channels of the other waveforms. Everything the waveform cell computes
//! is here, pure and tested: the viewer only draws.
//!
//! - **Leads** ([`LeadMap`]): by the Channel Source code (MDC `2:n` of the
//!   current CID 3001, or SCP-ECG `5.6.3-9-n` of PS3.16-2007, which real
//!   devices write; « Derived Lead » codes in the same place, marked; the
//!   SCP-ECG `-cal` channels left out), else by the Channel Label, else by
//!   the Code Meaning. The code `2:3` named « Lead III » follows its
//!   meaning: PS3.16-2011 gave `2:3` to III and to V1 (III is `2:61`).
//! - **Page** ([`ecg_page`]): `3x4+1` (four columns of 2.5 s, rhythm strip
//!   of 10 s), `6x2` (two columns of 5 s), `12x1`, one lead; a layout that
//!   needs the twelve standard leads falls back to `12x1` of the channels
//!   present. Rows of [`ROW_MV`] at the gain, the baseline at
//!   [`BASELINE_FRACTION`] of the row; a left margin holding the 1 mV,
//!   200 ms calibration pulse of each row, drawn through the same mapping
//!   as the tracings. The millimetre is a nominal screen millimetre
//!   ([`PX_PER_MM`], 96 CSS px per inch) times the cell's zoom.

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use crate::waveform::{
    AnnotationContent, Channel, Code, MultiplexGroup, TemporalRangeType, TemporalReference,
    WaveformDocument,
};

/// CSS pixels per nominal millimetre (96 px per inch). The real size of a
/// screen is unknown: a paper millimetre is this times the zoom.
pub const PX_PER_MM: f64 = 96.0 / 25.4;
/// Paper speeds offered (`ecg-speed`), mm/s.
pub const SPEEDS_MM_S: [f64; 2] = [25.0, 50.0];
/// Gains offered (`ecg-gain`), mm/mV.
pub const GAINS_MM_MV: [f64; 3] = [5.0, 10.0, 20.0];
/// Side of a small square of the paper.
pub const SMALL_SQUARE_MM: f64 = 1.0;
/// Side of a large square: five small ones.
pub const LARGE_SQUARE_MM: f64 = 5.0;
/// Time a page shows.
pub const PAGE_S: f64 = 10.0;
/// Height of a row, in millivolts at the gain.
pub const ROW_MV: f64 = 3.0;
/// Where the baseline lies in a row, from its top (more room above, for
/// the R waves).
pub const BASELINE_FRACTION: f64 = 0.6;
/// The calibration pulse: 1 mV for 200 ms.
pub const CALIBRATION_MV: f64 = 1.0;
pub const CALIBRATION_S: f64 = 0.2;
/// Left margin of a row before and after the calibration pulse.
const PULSE_BEFORE_MM: f64 = 2.0;
const PULSE_AFTER_MM: f64 = 3.0;
/// Columns of the `3x4+1` layout.
const THREE_BY_FOUR: [[Lead; 3]; 4] = [
    [Lead::I, Lead::II, Lead::III],
    [Lead::Avr, Lead::Avl, Lead::Avf],
    [Lead::V1, Lead::V2, Lead::V3],
    [Lead::V4, Lead::V5, Lead::V6],
];
/// Columns of the `6x2` layout.
const SIX_BY_TWO: [[Lead; 6]; 2] = [
    [
        Lead::I,
        Lead::II,
        Lead::III,
        Lead::Avr,
        Lead::Avl,
        Lead::Avf,
    ],
    [Lead::V1, Lead::V2, Lead::V3, Lead::V4, Lead::V5, Lead::V6],
];

/// The twelve standard leads, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Lead {
    I,
    II,
    III,
    Avr,
    Avl,
    Avf,
    V1,
    V2,
    V3,
    V4,
    V5,
    V6,
}

impl Lead {
    pub const ALL: [Lead; 12] = [
        Lead::I,
        Lead::II,
        Lead::III,
        Lead::Avr,
        Lead::Avl,
        Lead::Avf,
        Lead::V1,
        Lead::V2,
        Lead::V3,
        Lead::V4,
        Lead::V5,
        Lead::V6,
    ];

    /// Rank in display order.
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        [
            "I", "II", "III", "aVR", "aVL", "aVF", "V1", "V2", "V3", "V4", "V5", "V6",
        ][self.index()]
    }

    /// The `n` of MDC `2:n` and SCP-ECG `5.6.3-9-n` (CID 3001).
    pub fn number(self) -> u16 {
        [1, 2, 61, 62, 63, 64, 3, 4, 5, 6, 7, 8][self.index()]
    }

    /// The `n` of its MDC « Derived Lead » code.
    pub fn derived_number(self) -> u16 {
        [31, 32, 111, 112, 113, 114, 33, 34, 35, 36, 37, 38][self.index()]
    }

    /// A lead named in a label or a meaning: `II`, `Lead II`, `Lead I
    /// (Einthoven)`, `aVR, augmented voltage, right`, `Derived Lead V1`
    /// (derived); case and spaces ignored.
    pub fn from_name(text: &str) -> Option<(Lead, bool)> {
        let mut name = text.trim();
        if let Some(i) = name.find([',', '(']) {
            name = name[..i].trim();
        }
        let lower = name.to_ascii_lowercase();
        let (rest, derived) = match lower.strip_prefix("derived lead") {
            Some(rest) => (rest.trim(), true),
            None => (lower.strip_prefix("lead").unwrap_or(&lower).trim(), false),
        };
        let lead = Lead::ALL
            .into_iter()
            .find(|l| l.name().eq_ignore_ascii_case(rest))?;
        Some((lead, derived))
    }
}

/// The lead of a CID 3001 code: one of the twelve and whether it is a
/// derived lead. Other leads (V7, V4R…) and calibration channels give
/// `None`.
pub fn lead_of_code(code: &Code) -> Option<(Lead, bool)> {
    let number = match code.scheme.trim() {
        "MDC" => code.value.trim().strip_prefix("2:")?,
        "SCPECG" => code.value.trim().strip_prefix("5.6.3-9-")?,
        _ => return None,
    };
    let n: u16 = number.parse().ok()?;
    if let Some(lead) = Lead::ALL.into_iter().find(|l| l.number() == n) {
        return Some((lead, false));
    }
    // SCP-ECG numbers its calibration channels where MDC has derived leads.
    if code.scheme.trim() == "MDC" {
        return Lead::ALL
            .into_iter()
            .find(|l| l.derived_number() == n)
            .map(|l| (l, true));
    }
    None
}

/// An SCP-ECG calibration channel (`5.6.3-9-31` to `-60`, `-79` to `-85`):
/// not a lead, not drawn.
pub fn is_calibration_code(code: &Code) -> bool {
    code.scheme.trim() == "SCPECG"
        && code
            .value
            .trim()
            .strip_prefix("5.6.3-9-")
            .and_then(|n| n.parse::<u16>().ok())
            .is_some_and(|n| (31..=60).contains(&n) || (79..=85).contains(&n))
}

/// How a channel was recognised as a lead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LeadSource {
    Code,
    Label,
    Meaning,
}

/// What a channel of the shown group is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelLead {
    pub channel: usize,
    /// One of the twelve standard leads.
    pub lead: Option<Lead>,
    pub derived: bool,
    pub source: Option<LeadSource>,
    /// An SCP-ECG calibration channel: left out of the page and the CSV.
    pub calibration: bool,
    /// What to call it: the standard name, else its label, else its code
    /// meaning; `None` for the viewer's « Canal n ».
    pub name: Option<String>,
    /// Millivolts per unit of its values, when its unit is a voltage.
    pub mv_per_unit: Option<f64>,
}

/// The leads of a group: what each channel is, which channel holds each
/// standard lead (the first one found), and the display order (the
/// standard leads in order, then the other channels as stored, calibration
/// channels left out).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeadMap {
    pub channels: Vec<ChannelLead>,
    pub standard: [Option<usize>; 12],
    pub order: Vec<usize>,
}

fn recognise(channel: &Channel) -> (Option<(Lead, bool)>, Option<LeadSource>) {
    if let Some(code) = &channel.source {
        if let Some(found) = lead_of_code(code) {
            // The erratum of PS3.16-2011: « Lead III » coded 2:3.
            let named = Lead::from_name(&code.meaning);
            if code.scheme.trim() == "MDC"
                && code.value.trim() == "2:3"
                && named.is_some_and(|(l, _)| l == Lead::III)
            {
                return (named, Some(LeadSource::Meaning));
            }
            return (Some(found), Some(LeadSource::Code));
        }
        if crate::waveform::is_ecg_lead(code) || is_calibration_code(code) {
            // A lead the code names, not one of the twelve.
            return (None, None);
        }
    }
    if let Some(found) = channel.label.as_deref().and_then(Lead::from_name) {
        return (Some(found), Some(LeadSource::Label));
    }
    let meaning = channel.source.as_ref().map(|c| c.meaning.as_str());
    if let Some(found) = meaning.and_then(Lead::from_name) {
        return (Some(found), Some(LeadSource::Meaning));
    }
    (None, None)
}

impl LeadMap {
    pub fn of(group: &MultiplexGroup) -> LeadMap {
        let mut standard = [None; 12];
        let channels: Vec<ChannelLead> = group
            .channels
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let (found, source) = recognise(c);
                let lead = found.map(|(l, _)| l);
                if let Some(l) = lead
                    && standard[l.index()].is_none()
                {
                    standard[l.index()] = Some(i);
                }
                let calibration = c.source.as_ref().is_some_and(is_calibration_code)
                    || c.label
                        .as_deref()
                        .is_some_and(|l| l.trim().to_ascii_lowercase().ends_with("-cal"));
                let name = lead.map(|l| l.name().to_owned()).or_else(|| {
                    c.label
                        .clone()
                        .or_else(|| c.source.as_ref().map(|s| s.meaning.clone()))
                        .filter(|n| !n.trim().is_empty())
                });
                ChannelLead {
                    channel: i,
                    lead,
                    derived: found.is_some_and(|(_, d)| d),
                    source,
                    calibration,
                    name,
                    mv_per_unit: c.millivolts_per_unit(),
                }
            })
            .collect();
        let mut order: Vec<usize> = standard.iter().flatten().copied().collect();
        let others: Vec<usize> = channels
            .iter()
            .filter(|c| !c.calibration && !order.contains(&c.channel))
            .map(|c| c.channel)
            .collect();
        order.extend(others);
        LeadMap {
            channels,
            standard,
            order,
        }
    }

    /// The channel holding a standard lead.
    pub fn channel(&self, lead: Lead) -> Option<usize> {
        self.standard[lead.index()]
    }

    /// Whether the twelve standard leads are there.
    pub fn is_complete(&self) -> bool {
        self.standard.iter().all(Option::is_some)
    }

    pub fn name(&self, channel: usize) -> Option<&str> {
        self.channels.get(channel)?.name.as_deref()
    }

    fn lead(&self, channel: usize) -> Option<Lead> {
        self.channels.get(channel)?.lead
    }
}

/// A layout of the page (`ecg-layout`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EcgLayout {
    /// Four columns of 2.5 s of three leads, and a rhythm strip of 10 s.
    ThreeByFour,
    /// Two columns of 5 s: limb leads, then chest leads.
    SixByTwo,
    /// One row of 10 s per channel.
    TwelveByOne,
    /// One channel (its index in the group).
    Single(usize),
}

impl EcgLayout {
    /// `3x4+1`, `6x2`, `12x1`, `1:<channel>`.
    pub fn key(&self) -> String {
        match self {
            EcgLayout::ThreeByFour => "3x4+1".into(),
            EcgLayout::SixByTwo => "6x2".into(),
            EcgLayout::TwelveByOne => "12x1".into(),
            EcgLayout::Single(c) => format!("1:{c}"),
        }
    }

    pub fn parse(key: &str) -> Option<EcgLayout> {
        match key {
            "3x4+1" => Some(EcgLayout::ThreeByFour),
            "6x2" => Some(EcgLayout::SixByTwo),
            "12x1" => Some(EcgLayout::TwelveByOne),
            other => other
                .strip_prefix("1:")
                .and_then(|c| c.parse().ok())
                .map(EcgLayout::Single),
        }
    }
}

/// Speed, gain and zoom of the paper.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EcgScale {
    pub speed_mm_s: f64,
    pub gain_mm_mv: f64,
    /// The cell's zoom: CSS pixels per nominal millimetre over [`PX_PER_MM`].
    pub zoom: f64,
}

impl Default for EcgScale {
    fn default() -> EcgScale {
        EcgScale {
            speed_mm_s: 25.0,
            gain_mm_mv: 10.0,
            zoom: 1.0,
        }
    }
}

impl EcgScale {
    pub fn px_per_mm(&self) -> f64 {
        PX_PER_MM * self.zoom
    }

    pub fn px_per_s(&self) -> f64 {
        self.speed_mm_s * self.px_per_mm()
    }

    pub fn px_per_mv(&self) -> f64 {
        self.gain_mm_mv * self.px_per_mm()
    }

    /// Left margin of each row (holding the calibration pulse): a multiple
    /// of 5 mm at both speeds, so the large squares fall on the tracings'
    /// start.
    pub fn margin_mm(&self) -> f64 {
        PULSE_BEFORE_MM + CALIBRATION_S * self.speed_mm_s + PULSE_AFTER_MM
    }
}

/// One tracing on the page: a channel over a time window, in millimetres
/// from the page's top left corner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    pub channel: usize,
    pub lead: Option<Lead>,
    /// The rhythm strip of `3x4+1`.
    pub rhythm: bool,
    pub row: usize,
    pub column: usize,
    pub x_mm: f64,
    pub y_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    /// Height of 0 mV.
    pub baseline_mm: f64,
    /// Time window in the group, seconds from its start.
    pub start_s: f64,
    pub end_s: f64,
}

/// The calibration pulse at the start of a row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationPulse {
    pub row: usize,
    /// Where the pulse rises.
    pub x_mm: f64,
    pub baseline_mm: f64,
}

/// The pulse as a signal: (seconds from its rise, millivolts).
pub fn calibration_signal() -> Vec<[f64; 2]> {
    vec![
        [0.0, 0.0],
        [0.0, CALIBRATION_MV],
        [CALIBRATION_S, CALIBRATION_MV],
        [CALIBRATION_S, 0.0],
    ]
}

/// Lines of the millimetre paper, in pixels from the page's corner, each
/// with whether it is a large square's.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct EcgGrid {
    pub vertical: Vec<(f64, bool)>,
    pub horizontal: Vec<(f64, bool)>,
}

/// A page of tracings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EcgPage {
    /// The layout asked for, and the one shown.
    pub layout: EcgLayout,
    pub shown: EcgLayout,
    /// The layout needed the twelve standard leads, missing here.
    pub fell_back: bool,
    pub scale: EcgScale,
    /// Time window of the page (`start_s` clamped by [`max_start_s`]).
    pub start_s: f64,
    pub end_s: f64,
    pub rows: usize,
    pub margin_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    pub panels: Vec<Panel>,
    pub pulses: Vec<CalibrationPulse>,
    /// The channel of the rhythm strip.
    pub rhythm: Option<usize>,
}

/// The latest start of a page in a group.
pub fn max_start_s(group: &MultiplexGroup) -> f64 {
    (group.duration_s() - PAGE_S).max(0.0)
}

/// The start of the page after scrolling by `delta_s`, clamped.
pub fn scroll_start(group: &MultiplexGroup, start_s: f64, delta_s: f64) -> f64 {
    (start_s + delta_s).clamp(0.0, max_start_s(group))
}

/// The page of `layout` for `group`, from `start_s`. `rhythm` is the
/// channel of the rhythm strip (by default II, else the first shown).
pub fn ecg_page(
    group: &MultiplexGroup,
    leads: &LeadMap,
    layout: EcgLayout,
    rhythm: Option<usize>,
    scale: EcgScale,
    start_s: f64,
) -> EcgPage {
    let start_s = if start_s.is_finite() {
        start_s.clamp(0.0, max_start_s(group))
    } else {
        0.0
    };
    let needs_twelve = matches!(layout, EcgLayout::ThreeByFour | EcgLayout::SixByTwo);
    let single = match layout {
        EcgLayout::Single(c) if c < group.channels.len() => Some(c),
        _ => None,
    };
    let shown = if (needs_twelve && !leads.is_complete())
        || (matches!(layout, EcgLayout::Single(_)) && single.is_none())
    {
        EcgLayout::TwelveByOne
    } else {
        layout
    };
    let rhythm = rhythm
        .filter(|c| *c < group.channels.len())
        .or(leads.channel(Lead::II))
        .or(leads.order.first().copied());
    let margin_mm = scale.margin_mm();
    let row_mm = ROW_MV * scale.gain_mm_mv;
    let column_mm = |seconds: f64| seconds * scale.speed_mm_s;
    let mut panels = Vec::new();
    let mut panel = |channel: usize, row: usize, column: usize, from: f64, seconds: f64, rhythm| {
        let y_mm = row as f64 * row_mm;
        panels.push(Panel {
            channel,
            lead: leads.lead(channel),
            rhythm,
            row,
            column,
            x_mm: margin_mm + column_mm(from - start_s),
            y_mm,
            width_mm: column_mm(seconds),
            height_mm: row_mm,
            baseline_mm: y_mm + BASELINE_FRACTION * row_mm,
            start_s: from,
            end_s: from + seconds,
        });
    };
    let rows = match shown {
        EcgLayout::ThreeByFour => {
            for (column, leads_of) in THREE_BY_FOUR.iter().enumerate() {
                let from = start_s + 2.5 * column as f64;
                for (row, lead) in leads_of.iter().enumerate() {
                    if let Some(c) = leads.channel(*lead) {
                        panel(c, row, column, from, 2.5, false);
                    }
                }
            }
            match rhythm {
                Some(c) => {
                    panel(c, 3, 0, start_s, PAGE_S, true);
                    4
                }
                None => 3,
            }
        }
        EcgLayout::SixByTwo => {
            for (column, leads_of) in SIX_BY_TWO.iter().enumerate() {
                let from = start_s + 5.0 * column as f64;
                for (row, lead) in leads_of.iter().enumerate() {
                    if let Some(c) = leads.channel(*lead) {
                        panel(c, row, column, from, 5.0, false);
                    }
                }
            }
            6
        }
        EcgLayout::TwelveByOne => {
            for (row, &c) in leads.order.iter().enumerate() {
                panel(c, row, 0, start_s, PAGE_S, false);
            }
            leads.order.len()
        }
        EcgLayout::Single(c) => {
            panel(c, 0, 0, start_s, PAGE_S, false);
            1
        }
    };
    let pulses = (0..rows)
        .map(|row| CalibrationPulse {
            row,
            x_mm: PULSE_BEFORE_MM,
            baseline_mm: row as f64 * row_mm + BASELINE_FRACTION * row_mm,
        })
        .collect();
    EcgPage {
        layout,
        shown,
        fell_back: shown != layout,
        scale,
        start_s,
        end_s: start_s + PAGE_S,
        rows,
        margin_mm,
        width_mm: margin_mm + column_mm(PAGE_S),
        height_mm: rows as f64 * row_mm,
        panels,
        pulses,
        rhythm: rhythm.filter(|_| shown == EcgLayout::ThreeByFour),
    }
}

/// Least space between the columns of [`median_page`].
const MEDIAN_GAP_MM: f64 = 5.0;

/// A median (representative) beat, or any group shorter than a column, on a
/// page of its own: the twelve leads in the columns of `3x4` (I II III, aVR
/// aVL aVF, V1–V3, V4–V6), each over the whole group, the columns starting a
/// whole number of large squares apart; without the twelve leads, one row
/// per channel (`fell_back`). No rhythm strip; a calibration pulse per row.
pub fn median_page(group: &MultiplexGroup, leads: &LeadMap, scale: EcgScale) -> EcgPage {
    let seconds = group.duration_s().max(0.0);
    let margin_mm = scale.margin_mm();
    let row_mm = ROW_MV * scale.gain_mm_mv;
    let width = seconds * scale.speed_mm_s;
    let pitch = ((width + MEDIAN_GAP_MM) / LARGE_SQUARE_MM).ceil() * LARGE_SQUARE_MM;
    let complete = leads.is_complete();
    let mut panels = Vec::new();
    let mut panel = |channel: usize, row: usize, column: usize| {
        let y_mm = row as f64 * row_mm;
        panels.push(Panel {
            channel,
            lead: leads.lead(channel),
            rhythm: false,
            row,
            column,
            x_mm: margin_mm + column as f64 * pitch,
            y_mm,
            width_mm: width,
            height_mm: row_mm,
            baseline_mm: y_mm + BASELINE_FRACTION * row_mm,
            start_s: 0.0,
            end_s: seconds,
        });
    };
    let (shown, rows, columns) = if complete {
        for (column, leads_of) in THREE_BY_FOUR.iter().enumerate() {
            for (row, lead) in leads_of.iter().enumerate() {
                if let Some(c) = leads.channel(*lead) {
                    panel(c, row, column);
                }
            }
        }
        (EcgLayout::ThreeByFour, 3, THREE_BY_FOUR.len())
    } else {
        for (row, &c) in leads.order.iter().enumerate() {
            panel(c, row, 0);
        }
        (EcgLayout::TwelveByOne, leads.order.len(), 1)
    };
    let pulses = (0..rows)
        .map(|row| CalibrationPulse {
            row,
            x_mm: PULSE_BEFORE_MM,
            baseline_mm: row as f64 * row_mm + BASELINE_FRACTION * row_mm,
        })
        .collect();
    EcgPage {
        layout: EcgLayout::ThreeByFour,
        shown,
        fell_back: !complete,
        scale,
        start_s: 0.0,
        end_s: seconds,
        rows,
        margin_mm,
        width_mm: margin_mm + (columns.max(1) - 1) as f64 * pitch + width,
        height_mm: rows as f64 * row_mm,
        panels,
        pulses,
        rhythm: None,
    }
}

/// Min and max of each of `columns` equal runs of `values` (`NaN`
/// skipped); `None` for a column without a value. A peak shorter than a
/// column is kept.
pub fn decimate(values: &[f32], columns: usize) -> Vec<Option<(f32, f32)>> {
    let mut out = vec![None; columns];
    if columns == 0 || values.is_empty() {
        return out;
    }
    for (i, &v) in values.iter().enumerate() {
        if v.is_nan() {
            continue;
        }
        let c = (i as u128 * columns as u128 / values.len() as u128) as usize;
        let cell: &mut Option<(f32, f32)> = &mut out[c];
        *cell = Some(match *cell {
            None => (v, v),
            Some((lo, hi)) => (lo.min(v), hi.max(v)),
        });
    }
    out
}

/// The polylines of `values` (sample `i` at `t0 + i / hz` seconds) mapped
/// to pixels by `point(t, value)`, over `[start, end]` seconds and
/// `width_px` pixels: one point per sample, or the min and max of each
/// pixel column beyond a sample per pixel; gaps break the lines.
fn polylines(
    values: &[f32],
    t0: f64,
    hz: f64,
    start: f64,
    end: f64,
    width_px: f64,
    point: impl Fn(f64, f64) -> [f64; 2],
) -> Vec<Vec<[f64; 2]>> {
    let mut lines: Vec<Vec<[f64; 2]>> = Vec::new();
    if values.is_empty() || hz <= 0.0 || end <= start || width_px <= 0.0 {
        return lines;
    }
    let first = ((start - t0) * hz).ceil().max(0.0);
    let last = ((end - t0) * hz).floor().min(values.len() as f64 - 1.0);
    if last < first {
        return lines;
    }
    let (first, last) = (first as usize, last as usize);
    let window = &values[first..=last];
    let mut current: Vec<[f64; 2]> = Vec::new();
    let mut flush = |current: &mut Vec<[f64; 2]>| {
        if !current.is_empty() {
            lines.push(std::mem::take(current));
        }
    };
    let samples_per_px = hz * (end - start) / width_px;
    if samples_per_px <= 1.0 {
        for (k, &v) in window.iter().enumerate() {
            if v.is_nan() {
                flush(&mut current);
            } else {
                current.push(point(t0 + (first + k) as f64 / hz, f64::from(v)));
            }
        }
    } else {
        let columns = (window.len() as f64 / samples_per_px).ceil() as usize;
        let per_column = window.len() as f64 / columns as f64;
        for (c, cell) in decimate(window, columns).into_iter().enumerate() {
            let Some((lo, hi)) = cell else {
                flush(&mut current);
                continue;
            };
            let t = t0 + (first as f64 + (c as f64 + 0.5) * per_column - 0.5) / hz;
            let a = point(t, f64::from(lo));
            let b = point(t, f64::from(hi));
            // From the end nearer to the previous point.
            let (p, q) = match current.last() {
                Some(prev) if (prev[1] - b[1]).abs() < (prev[1] - a[1]).abs() => (b, a),
                _ => (a, b),
            };
            current.push(p);
            if q != p {
                current.push(q);
            }
        }
    }
    flush(&mut current);
    lines
}

impl EcgPage {
    pub fn px(&self, mm: f64) -> f64 {
        mm * self.scale.px_per_mm()
    }

    pub fn width_px(&self) -> f64 {
        self.px(self.width_mm)
    }

    pub fn height_px(&self) -> f64 {
        self.px(self.height_mm)
    }

    /// The pixel of time `t_s` (group time) and `mv` in a panel.
    pub fn point_px(&self, panel: &Panel, t_s: f64, mv: f64) -> [f64; 2] {
        let x = panel.x_mm + (t_s - panel.start_s) * self.scale.speed_mm_s;
        let y = panel.baseline_mm - mv * self.scale.gain_mm_mv;
        [self.px(x), self.px(y)]
    }

    /// The time and millivolts of a pixel in a panel.
    pub fn value_at(&self, panel: &Panel, x_px: f64, y_px: f64) -> (f64, f64) {
        let x = x_px / self.scale.px_per_mm();
        let y = y_px / self.scale.px_per_mm();
        (
            panel.start_s + (x - panel.x_mm) / self.scale.speed_mm_s,
            (panel.baseline_mm - y) / self.scale.gain_mm_mv,
        )
    }

    /// The panel under a pixel.
    pub fn panel_at(&self, x_px: f64, y_px: f64) -> Option<usize> {
        let (x, y) = (x_px / self.scale.px_per_mm(), y_px / self.scale.px_per_mm());
        self.panels.iter().position(|p| {
            x >= p.x_mm && x <= p.x_mm + p.width_mm && y >= p.y_mm && y <= p.y_mm + p.height_mm
        })
    }

    /// The tracing of a panel in pixels.
    pub fn trace(&self, panel: &Panel, group: &MultiplexGroup) -> Vec<Vec<[f64; 2]>> {
        let Some(channel) = group.channels.get(panel.channel) else {
            return Vec::new();
        };
        let mv = channel.millivolts_per_unit().unwrap_or(1.0);
        polylines(
            &channel.values,
            channel.offset_s,
            group.sampling_hz,
            panel.start_s,
            panel.end_s,
            self.px(panel.width_mm),
            |t, v| self.point_px(panel, t, v * mv),
        )
    }

    /// The calibration pulse in pixels, through the tracings' mapping.
    pub fn pulse_px(&self, pulse: &CalibrationPulse) -> Vec<[f64; 2]> {
        let carrier = Panel {
            channel: 0,
            lead: None,
            rhythm: false,
            row: pulse.row,
            column: 0,
            x_mm: pulse.x_mm,
            y_mm: 0.0,
            width_mm: 0.0,
            height_mm: 0.0,
            baseline_mm: pulse.baseline_mm,
            start_s: 0.0,
            end_s: CALIBRATION_S,
        };
        let lead_in = PULSE_BEFORE_MM / self.scale.speed_mm_s;
        let lead_out = CALIBRATION_S + PULSE_AFTER_MM / self.scale.speed_mm_s;
        std::iter::once([-lead_in, 0.0])
            .chain(calibration_signal())
            .chain(std::iter::once([lead_out, 0.0]))
            .map(|[t, mv]| self.point_px(&carrier, t, mv))
            .collect()
    }

    /// The millimetre lines of the page.
    pub fn grid(&self) -> EcgGrid {
        let lines = |extent: f64| {
            (0..=extent.floor() as usize)
                .map(|k| (self.px(k as f64 * SMALL_SQUARE_MM), k % 5 == 0))
                .collect()
        };
        EcgGrid {
            vertical: lines(self.width_mm),
            horizontal: lines(self.height_mm),
        }
    }

    /// A caliper dragged in panel `panel` from one pixel to another (each
    /// end kept within the panel's time window).
    pub fn caliper(&self, panel: usize, from: [f64; 2], to: [f64; 2]) -> Caliper {
        let p = &self.panels[panel.min(self.panels.len().saturating_sub(1))];
        let point = |[x, y]: [f64; 2]| {
            let (t, mv) = self.value_at(p, x, y);
            CaliperPoint {
                t_s: t.clamp(p.start_s, p.end_s),
                mv,
            }
        };
        Caliper {
            channel: p.channel,
            rhythm: p.rhythm,
            start: point(from),
            end: point(to),
        }
    }

    /// The panel a caliper lies in: of its channel and kind, holding its
    /// start.
    fn caliper_panel(&self, caliper: &Caliper) -> Option<&Panel> {
        let candidates = || {
            self.panels
                .iter()
                .filter(|p| p.channel == caliper.channel && p.rhythm == caliper.rhythm)
        };
        candidates()
            .find(|p| caliper.start.t_s >= p.start_s && caliper.start.t_s <= p.end_s)
            .or_else(|| candidates().next())
    }

    /// The two ends of a caliper in pixels, when its channel is shown.
    pub fn caliper_px(&self, caliper: &Caliper) -> Option<[[f64; 2]; 2]> {
        let p = self.caliper_panel(caliper)?;
        Some([
            self.point_px(p, caliper.start.t_s, caliper.start.mv),
            self.point_px(p, caliper.end.t_s, caliper.end.mv),
        ])
    }

    /// The caliper end within `tolerance_px` of a pixel (the nearest).
    pub fn hit_caliper(
        &self,
        calipers: &[Caliper],
        x_px: f64,
        y_px: f64,
        tolerance_px: f64,
    ) -> Option<(usize, CaliperEnd)> {
        nearest_end(
            calipers.iter().map(|c| self.caliper_px(c)),
            x_px,
            y_px,
            tolerance_px,
        )
    }

    /// The caliper with one end moved to a pixel (kept within its panel's
    /// time window).
    pub fn move_caliper(&self, caliper: &Caliper, end: CaliperEnd, to: [f64; 2]) -> Caliper {
        let Some(p) = self.caliper_panel(caliper) else {
            return *caliper;
        };
        let (t, mv) = self.value_at(p, to[0], to[1]);
        let point = CaliperPoint {
            t_s: t.clamp(p.start_s, p.end_s),
            mv,
        };
        match end {
            CaliperEnd::Start => Caliper {
                start: point,
                ..*caliper
            },
            CaliperEnd::End => Caliper {
                end: point,
                ..*caliper
            },
        }
    }
}

/// The end of the calipers (their ends in pixels, `None` when not shown)
/// nearest to a pixel, within `tolerance_px`.
fn nearest_end(
    ends: impl Iterator<Item = Option<[[f64; 2]; 2]>>,
    x_px: f64,
    y_px: f64,
    tolerance_px: f64,
) -> Option<(usize, CaliperEnd)> {
    let mut best: Option<(f64, usize, CaliperEnd)> = None;
    for (i, ends) in ends.enumerate() {
        let Some([a, b]) = ends else {
            continue;
        };
        for (p, end) in [(a, CaliperEnd::Start), (b, CaliperEnd::End)] {
            let d = (p[0] - x_px).hypot(p[1] - y_px);
            if d <= tolerance_px && best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, i, end));
            }
        }
    }
    best.map(|(_, i, end)| (i, end))
}

/// An end of a caliper: group time and millivolts (on stacked channels,
/// the value in the channel's unit).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CaliperPoint {
    pub t_s: f64,
    pub mv: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaliperEnd {
    Start,
    End,
}

/// A caliper on a tracing: on a channel (its rhythm strip or not), from
/// one point to another.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Caliper {
    pub channel: usize,
    pub rhythm: bool,
    pub start: CaliperPoint,
    pub end: CaliperPoint,
}

impl Caliper {
    /// Δt, in milliseconds.
    pub fn interval_ms(&self) -> f64 {
        (self.end.t_s - self.start.t_s).abs() * 1000.0
    }

    /// The rate of that interval, 60 000 / Δt; `None` under a millisecond.
    pub fn rate_bpm(&self) -> Option<f64> {
        let ms = self.interval_ms();
        (ms >= 1.0).then(|| 60_000.0 / ms)
    }

    /// ΔV between the two ends, in millivolts (end minus start).
    pub fn amplitude_mv(&self) -> f64 {
        self.end.mv - self.start.mv
    }

    /// ΔV of the signal under the two ends (nearest samples), in
    /// millivolts; `None` outside the recording, on a gap, or without a
    /// voltage unit.
    pub fn signal_amplitude_mv(&self, group: &MultiplexGroup) -> Option<f64> {
        let channel = group.channels.get(self.channel)?;
        let mv = channel.millivolts_per_unit()?;
        let at = |t: f64| {
            let i = ((t - channel.offset_s) * group.sampling_hz).round();
            if i < 0.0 {
                return None;
            }
            let v = *channel.values.get(i as usize)?;
            (!v.is_nan()).then(|| f64::from(v) * mv)
        };
        Some(at(self.end.t_s)? - at(self.start.t_s)?)
    }
}

/// A global measurement the device names (TID 3713: CID 3687/3689, 3227,
/// 3229), by our table rather than the file's meaning (W7: the ELI250
/// calls its T axis « QRS Axis »).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EcgMeasure {
    VentricularRate,
    AtrialRate,
    HeartRate,
    Pr,
    Qrs,
    Qt,
    Qtc,
    QtcBazett,
    QtcFridericia,
    QtcHodges,
    QtcFramingham,
    Rr,
    Pp,
    PAxis,
    QrsAxis,
    TAxis,
}

impl EcgMeasure {
    pub const ALL: [EcgMeasure; 16] = [
        EcgMeasure::VentricularRate,
        EcgMeasure::AtrialRate,
        EcgMeasure::HeartRate,
        EcgMeasure::Pr,
        EcgMeasure::Qrs,
        EcgMeasure::Qt,
        EcgMeasure::Qtc,
        EcgMeasure::QtcBazett,
        EcgMeasure::QtcFridericia,
        EcgMeasure::QtcHodges,
        EcgMeasure::QtcFramingham,
        EcgMeasure::Rr,
        EcgMeasure::Pp,
        EcgMeasure::PAxis,
        EcgMeasure::QrsAxis,
        EcgMeasure::TAxis,
    ];

    /// Its codes as (value, scheme): MDC (current PS3.16), SCP-ECG
    /// (PS3.16-2007, written by the devices), LOINC as GE MACLB writes it.
    pub fn codes(self) -> &'static [(&'static str, &'static str)] {
        use EcgMeasure::*;
        match self {
            VentricularRate => &[("2:16016", "MDC"), ("5.10.2.5-1", "SCPECG")],
            AtrialRate => &[("2:16020", "MDC"), ("5.10.2.5-3", "SCPECG")],
            HeartRate => &[("8867-4", "LN")],
            Pr => &[("2:15872", "MDC"), ("5.13.5-7", "SCPECG")],
            Qrs => &[("2:16156", "MDC"), ("5.13.5-9", "SCPECG")],
            Qt => &[("2:16160", "MDC"), ("5.13.5-11", "SCPECG")],
            Qtc => &[("2:15876", "MDC"), ("5.10.2.5-5", "SCPECG")],
            QtcBazett => &[("2:15880", "MDC")],
            QtcFridericia => &[("2:15892", "MDC")],
            QtcHodges => &[("2:15888", "MDC")],
            QtcFramingham => &[("2:15884", "MDC")],
            Rr => &[("2:16168", "MDC"), ("5.10.2.1-3", "SCPECG")],
            Pp => &[("2:16140", "MDC"), ("5.10.2.1-5", "SCPECG")],
            PAxis => &[("2:16128", "MDC"), ("5.10.3-11", "SCPECG")],
            QrsAxis => &[("2:16132", "MDC"), ("5.10.3-13", "SCPECG")],
            TAxis => &[("2:16136", "MDC"), ("5.10.3-15", "SCPECG")],
        }
    }

    pub fn of_code(code: &Code) -> Option<EcgMeasure> {
        let (value, scheme) = (code.value.trim(), code.scheme.trim());
        EcgMeasure::ALL
            .into_iter()
            .find(|m| m.codes().iter().any(|(v, s)| *v == value && *s == scheme))
    }

    /// Its name (English; the viewer translates by the measure).
    pub fn name(self) -> &'static str {
        use EcgMeasure::*;
        match self {
            VentricularRate => "Ventricular heart rate",
            AtrialRate => "Atrial heart rate",
            HeartRate => "Heart rate",
            Pr => "PR interval",
            Qrs => "QRS duration",
            Qt => "QT interval",
            Qtc => "QTc interval",
            QtcBazett => "QTc interval (Bazett)",
            QtcFridericia => "QTc interval (Fridericia)",
            QtcHodges => "QTc interval (Hodges)",
            QtcFramingham => "QTc interval (Framingham)",
            Rr => "RR interval",
            Pp => "PP interval",
            PAxis => "P axis",
            QrsAxis => "QRS axis",
            TAxis => "T axis",
        }
    }
}

/// A row of the device's measurements (`ecg-measurements`): a global
/// numeric annotation (W8: on (M, 0), without Temporal Range Type).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceMeasurement {
    /// Index in the document's annotations.
    pub annotation: usize,
    pub measure: Option<EcgMeasure>,
    /// Our name when the code is known, else the file's meaning.
    pub name: String,
    pub code: Code,
    pub value: f64,
    /// The units as the file gives them (never corrected).
    pub units: Option<Code>,
}

fn name_of(code: &Code) -> String {
    EcgMeasure::of_code(code).map_or_else(|| code.meaning.clone(), |m| m.name().to_owned())
}

/// The device's global measurements, in file order.
pub fn device_measurements(doc: &WaveformDocument) -> Vec<DeviceMeasurement> {
    doc.annotations
        .iter()
        .enumerate()
        .filter(|(_, a)| a.is_global())
        .filter_map(|(i, a)| match &a.content {
            AnnotationContent::Numeric { name, value, units } => Some(DeviceMeasurement {
                annotation: i,
                measure: EcgMeasure::of_code(name),
                name: name_of(name),
                code: name.clone(),
                value: *value,
                units: units.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// The device's statements: its global texts, and its global coded
/// statements as « name: value » (shown as « Texte de l'appareil, non
/// validé »).
pub fn device_texts(doc: &WaveformDocument) -> Vec<String> {
    doc.annotations
        .iter()
        .filter(|a| a.is_global())
        .filter_map(|a| match &a.content {
            AnnotationContent::Text(t) => Some(t.clone()),
            AnnotationContent::Coded { name, value } => {
                Some(format!("{}: {}", name.meaning, value.meaning))
            }
            AnnotationContent::Concept(name) => Some(name.meaning.clone()),
            AnnotationContent::Numeric { .. } => None,
        })
        .collect()
}

/// A mark of the device on the tracings (W6: on the (M, C) it gives, even
/// when the device attaches it to the wrong group).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub annotation: usize,
    /// Index of its multiplex group.
    pub group: usize,
    /// Indices of its channels in that group; empty for all of them.
    pub channels: Vec<usize>,
    pub range: Option<TemporalRangeType>,
    /// Group times of its positions (sample 1 is the group's start plus
    /// the channel's offset); empty when it gives none it can be placed by.
    pub times_s: Vec<f64>,
    pub label: String,
    pub group_number: Option<u32>,
}

fn format_value(value: f64) -> String {
    let text = format!("{value:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".into()
    } else {
        text.into()
    }
}

/// The non-global annotations of the document, placed in time.
pub fn marks(doc: &WaveformDocument) -> Vec<Mark> {
    doc.annotations
        .iter()
        .enumerate()
        .filter(|(_, a)| !a.is_global())
        .filter_map(|(i, a)| {
            let &(m, _) = a.channels.first()?;
            let group_index = usize::from(m).checked_sub(1)?;
            let group = doc.groups.get(group_index)?;
            let channels: Vec<usize> = a
                .channels
                .iter()
                .filter(|&&(g, c)| g == m && c > 0)
                .map(|&(_, c)| usize::from(c) - 1)
                .filter(|&c| c < group.channels.len())
                .collect();
            let offset = channels
                .first()
                .and_then(|&c| group.channels.get(c))
                .map_or(0.0, |c| c.offset_s);
            let times_s = match &a.reference {
                Some(TemporalReference::SamplePositions(p)) => p
                    .iter()
                    .map(|&s| offset + f64::from(s.max(1) - 1) / group.sampling_hz)
                    .collect(),
                Some(TemporalReference::TimeOffsets(t)) => t.clone(),
                _ => Vec::new(),
            };
            let label = match &a.content {
                AnnotationContent::Text(t) => t.clone(),
                AnnotationContent::Concept(name) => name_of(name),
                AnnotationContent::Coded { name, value } => {
                    format!("{}: {}", name_of(name), value.meaning)
                }
                AnnotationContent::Numeric { name, value, units } => {
                    let unit = units
                        .as_ref()
                        .map_or(String::new(), |u| format!(" {}", u.value));
                    format!("{} = {}{unit}", name_of(name), format_value(*value))
                }
            };
            Some(Mark {
                annotation: i,
                group: group_index,
                channels,
                range: a.range_type.clone(),
                times_s,
                label,
                group_number: a.group_number,
            })
        })
        .collect()
}

/// One CSV field, safe for a spreadsheet (as the viewer's `csv_field`): a
/// leading `=`, `+`, `-`, `@`, tab or carriage return is prefixed with a
/// quote, and a field with `;`, `"` or a newline is quoted.
fn csv_field(value: &str) -> String {
    let body = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    if body.contains([';', '"', '\n', '\r']) {
        format!("\"{}\"", body.replace('"', "\"\""))
    } else {
        body
    }
}

fn csv_number(value: f64) -> String {
    if value.is_finite() {
        format_value(value)
    } else {
        String::new()
    }
}

/// The group as CSV (`;`, decimal point): the time in milliseconds from the
/// group's start, then one column per shown channel in display order —
/// a voltage in microvolts, another unit as is, named in the header; a gap
/// is an empty cell.
pub fn csv(group: &MultiplexGroup, leads: &LeadMap) -> String {
    let mut header = vec!["Temps (ms)".to_owned()];
    let mut columns: Vec<(&[f32], f64)> = Vec::new();
    for &c in &leads.order {
        let channel = &group.channels[c];
        let name = leads
            .name(c)
            .map_or_else(|| format!("Canal {}", c + 1), str::to_owned);
        let (unit, factor) = match channel.millivolts_per_unit() {
            Some(mv) => ("µV".to_owned(), mv * 1000.0),
            None => (
                channel
                    .units
                    .as_ref()
                    .map_or_else(String::new, |u| u.value.clone()),
                1.0,
            ),
        };
        header.push(csv_field(&if unit.is_empty() {
            name
        } else {
            format!("{name} ({unit})")
        }));
        columns.push((&channel.values, factor));
    }
    let mut out = header.join(";");
    out.push('\n');
    for i in 0..group.samples {
        out.push_str(&csv_number(i as f64 * 1000.0 / group.sampling_hz));
        for (values, factor) in &columns {
            out.push(';');
            if let Some(v) = values.get(i) {
                out.push_str(&csv_number(f64::from(*v) * factor));
            }
        }
        out.push('\n');
    }
    out
}

/// A row of stacked channels (the waveforms that are not ECGs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StackedRow {
    pub channel: usize,
    pub y_px: f64,
    pub height_px: f64,
    /// The values at the bottom and at the top of the row.
    pub min: f64,
    pub max: f64,
}

/// Channels stacked one per row over a time window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StackedPage {
    pub rows: Vec<StackedRow>,
    pub start_s: f64,
    pub end_s: f64,
    pub width_px: f64,
    pub px_per_s: f64,
}

/// The range of the values (`NaN` skipped); a flat channel gets ±1 (or
/// ±10 %) about its value.
pub fn auto_range(values: &[f32]) -> Option<(f64, f64)> {
    let (lo, hi) = values
        .iter()
        .filter(|v| !v.is_nan())
        .fold(None, |acc: Option<(f32, f32)>, &v| {
            Some(acc.map_or((v, v), |(lo, hi)| (lo.min(v), hi.max(v))))
        })?;
    let (lo, hi) = (f64::from(lo), f64::from(hi));
    if hi > lo {
        Some((lo, hi))
    } else {
        let pad = (lo.abs() * 0.1).max(1.0);
        Some((lo - pad, hi + pad))
    }
}

/// The channels of a group in rows of `row_height_px`, over `window_s`
/// from `start_s` across `width_px`; each row's range is its channel's
/// over the whole group, divided by its gain (`gains[i]`, 1 when absent)
/// about its centre.
pub fn stacked_page(
    group: &MultiplexGroup,
    width_px: f64,
    row_height_px: f64,
    start_s: f64,
    window_s: f64,
    gains: &[f64],
) -> StackedPage {
    let rows = group
        .channels
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (lo, hi) = auto_range(&c.values).unwrap_or((-1.0, 1.0));
            let gain = gains.get(i).copied().filter(|g| *g > 0.0).unwrap_or(1.0);
            let (centre, half) = ((lo + hi) / 2.0, (hi - lo) / 2.0 / gain);
            StackedRow {
                channel: i,
                y_px: i as f64 * row_height_px,
                height_px: row_height_px,
                min: centre - half,
                max: centre + half,
            }
        })
        .collect();
    let window_s = if window_s > 0.0 { window_s } else { 1.0 };
    StackedPage {
        rows,
        start_s,
        end_s: start_s + window_s,
        width_px,
        px_per_s: width_px / window_s,
    }
}

impl StackedPage {
    pub fn x_px(&self, t_s: f64) -> f64 {
        (t_s - self.start_s) * self.px_per_s
    }

    pub fn y_px(&self, row: usize, value: f64) -> f64 {
        let r = &self.rows[row];
        r.y_px + (r.max - value) / (r.max - r.min) * r.height_px
    }

    /// Time and value of a pixel in a row.
    pub fn value_at(&self, row: usize, x_px: f64, y_px: f64) -> (f64, f64) {
        let r = &self.rows[row];
        (
            self.start_s + x_px / self.px_per_s,
            r.max - (y_px - r.y_px) / r.height_px * (r.max - r.min),
        )
    }

    /// The row under a pixel.
    pub fn row_at(&self, y_px: f64) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| y_px >= r.y_px && y_px <= r.y_px + r.height_px)
    }

    fn caliper_point(&self, row: usize, [x, y]: [f64; 2]) -> CaliperPoint {
        let (t, value) = self.value_at(row, x, y);
        CaliperPoint {
            t_s: t.clamp(self.start_s, self.end_s),
            mv: value,
        }
    }

    /// A caliper dragged in row `row` from one pixel to another: time and
    /// value (in the channel's unit, held in `mv`), each end within the
    /// window.
    pub fn caliper(&self, row: usize, from: [f64; 2], to: [f64; 2]) -> Caliper {
        let row = row.min(self.rows.len().saturating_sub(1));
        Caliper {
            channel: self.rows.get(row).map_or(0, |r| r.channel),
            rhythm: false,
            start: self.caliper_point(row, from),
            end: self.caliper_point(row, to),
        }
    }

    fn caliper_row(&self, caliper: &Caliper) -> Option<usize> {
        self.rows.iter().position(|r| r.channel == caliper.channel)
    }

    /// The two ends of a caliper in pixels, when its channel is shown.
    pub fn caliper_px(&self, caliper: &Caliper) -> Option<[[f64; 2]; 2]> {
        let row = self.caliper_row(caliper)?;
        let px = |p: &CaliperPoint| [self.x_px(p.t_s), self.y_px(row, p.mv)];
        Some([px(&caliper.start), px(&caliper.end)])
    }

    /// The caliper end within `tolerance_px` of a pixel (the nearest).
    pub fn hit_caliper(
        &self,
        calipers: &[Caliper],
        x_px: f64,
        y_px: f64,
        tolerance_px: f64,
    ) -> Option<(usize, CaliperEnd)> {
        nearest_end(
            calipers.iter().map(|c| self.caliper_px(c)),
            x_px,
            y_px,
            tolerance_px,
        )
    }

    /// The caliper with one end moved to a pixel (kept within the window).
    pub fn move_caliper(&self, caliper: &Caliper, end: CaliperEnd, to: [f64; 2]) -> Caliper {
        let Some(row) = self.caliper_row(caliper) else {
            return *caliper;
        };
        let point = self.caliper_point(row, to);
        match end {
            CaliperEnd::Start => Caliper {
                start: point,
                ..*caliper
            },
            CaliperEnd::End => Caliper {
                end: point,
                ..*caliper
            },
        }
    }

    /// The tracing of a row in pixels.
    pub fn trace(&self, row: usize, group: &MultiplexGroup) -> Vec<Vec<[f64; 2]>> {
        let Some(channel) = self
            .rows
            .get(row)
            .and_then(|r| group.channels.get(r.channel))
        else {
            return Vec::new();
        };
        polylines(
            &channel.values,
            channel.offset_s,
            group.sampling_hz,
            self.start_s,
            self.end_s,
            self.width_px,
            |t, v| [self.x_px(t), self.y_px(row, v)],
        )
    }
}
