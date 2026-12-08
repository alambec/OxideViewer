//! Dose-volume histograms in the viewer: the report the DVH dialog shows
//! (curves and statistics per structure), built from the DVH Sequence of an
//! RT Dose or computed from the dose volume and a loaded structure set, and
//! its CSV export.

use oxideviewer_core::dvh::{Dvh, DvhStats, stored_dvhs};
use oxideviewer_core::json::DicomJson;
use oxideviewer_core::rtstruct::{RoiStatus, StructureGeometry};
use oxideviewer_core::seg::model::SEGMENT_COLORS;

use crate::i18n::{tr, trf};

/// Where the curves of a report come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DvhSource {
    /// The DVH Sequence of the RT Dose.
    File,
    /// Computed by the viewer from the dose grid and the contours.
    Computed,
}

/// What the dialog shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DvhView {
    /// Curves and statistics.
    Chart,
    /// Statistics only (« Dose par structure »).
    Table,
}

/// One structure of a report.
#[derive(Debug, Clone, PartialEq)]
pub struct DvhRow {
    /// ROI number in the structure set, when known.
    pub roi: Option<i32>,
    pub name: String,
    pub color: [u8; 3],
    /// The curve, or why there is none.
    pub dvh: Result<Dvh, String>,
}

/// The dose that is 100 % for the objectives given in % of the dose: a
/// prescription or the dose the user typed, never a maximum taken for want
/// of a better one.
#[derive(Debug, Clone, PartialEq)]
pub struct DvhReference {
    pub gy: f64,
    /// Where it comes from (translated).
    pub source: String,
}

/// What the DVH dialog shows.
#[derive(Debug, Clone, PartialEq)]
pub struct DvhReport {
    pub title: String,
    /// Dose and structure set it was made from, for the subtitle.
    pub subtitle: String,
    pub source: DvhSource,
    pub view: DvhView,
    /// Unit of the doses (`Gy`, `rel.`).
    pub unit: String,
    /// Reference of the objectives in % of the dose, when there is one.
    pub reference: Option<DvhReference>,
    pub rows: Vec<DvhRow>,
}

impl DvhReport {
    /// Largest dose of the curves (end of the dose axis).
    pub fn max_dose(&self) -> f64 {
        self.rows
            .iter()
            .filter_map(|r| r.dvh.as_ref().ok())
            .map(|d| d.stats.max.max(d.dose.last().copied().unwrap_or(0.0)))
            .fold(0.0, f64::max)
    }
}

/// Colour of structure `rank` without a colour of its own.
fn palette(rank: usize) -> [u8; 3] {
    SEGMENT_COLORS[rank % SEGMENT_COLORS.len()]
}

/// Rows of the DVHs an RT Dose carries (`dose` = its metadata); structure
/// names and colours from `structures` when it is the structure set the dose
/// refers to.
pub fn file_rows(dose: &DicomJson, structures: Option<&StructureGeometry>) -> Vec<DvhRow> {
    stored_dvhs(dose)
        .into_iter()
        .enumerate()
        .map(|(rank, stored)| {
            let roi = stored.rois.first().copied();
            let known = roi.and_then(|n| structures.and_then(|s| s.roi(n)));
            let name = match (known, &stored.rois[..]) {
                (Some(r), [_]) => r.name.clone(),
                (_, []) => trf("HDV {n}", &[("n", (rank + 1).to_string())]),
                (_, numbers) => numbers
                    .iter()
                    .map(|n| {
                        structures.and_then(|s| s.roi(*n)).map_or_else(
                            || trf("ROI {n}", &[("n", n.to_string())]),
                            |r| r.name.clone(),
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" + "),
            };
            DvhRow {
                roi,
                name,
                color: known.map_or_else(|| palette(rank), |r| r.color),
                dvh: stored.dvh.map_err(|e| tr(e.message()).to_owned()),
            }
        })
        .collect()
}

/// The structures of `geometry` a DVH can be computed for: closed contours
/// in the frame of reference of the series.
pub fn computable(geometry: &StructureGeometry) -> Vec<i32> {
    geometry
        .rois
        .iter()
        .filter(|r| r.status == RoiStatus::Shown && !r.planes.is_empty())
        .map(|r| r.number)
        .collect()
}

/// Statistics of the rows as CSV (`;`, decimal point), doses in `unit`.
pub fn stats_csv(report: &DvhReport) -> String {
    let unit = &report.unit;
    let mut out = format!(
        "Structure;Volume (cm3);Dmin ({unit});Dmoy ({unit});Dmax ({unit});D98 ({unit});D95 ({unit});D50 ({unit});D2 ({unit})\n"
    );
    for row in &report.rows {
        // Escaped so a structure name from the PACS cannot inject a formula.
        let name = crate::format::csv_field(&row.name);
        match &row.dvh {
            Ok(dvh) => {
                let s = dvh.stats;
                let volume = s.volume_cm3.map(|v| format!("{v:.2}")).unwrap_or_default();
                let doses = [s.min, s.mean, s.max, s.d98, s.d95, s.d50, s.d2]
                    .map(|d| format!("{d:.2}"))
                    .join(";");
                out.push_str(&format!("{name};{volume};{doses}\n"));
            }
            Err(e) => out.push_str(&format!("{name};{};;;;;;;\n", crate::format::csv_field(e))),
        }
    }
    out
}

/// A dose for the table: 2 decimals.
pub fn dose_text(value: f64) -> String {
    format!("{value:.2}")
}

/// Statistics shown in the table, in order: (header, value).
pub fn stats_cells(stats: &DvhStats) -> [(&'static str, String); 8] {
    [
        (
            "Volume (cm³)",
            stats
                .volume_cm3
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "–".into()),
        ),
        ("Dmin", dose_text(stats.min)),
        ("Dmoy", dose_text(stats.mean)),
        ("Dmax", dose_text(stats.max)),
        ("D98", dose_text(stats.d98)),
        ("D95", dose_text(stats.d95)),
        ("D50", dose_text(stats.d50)),
        ("D2", dose_text(stats.d2)),
    ]
}

/// Ticks of an axis from 0 to at least `max`: steps of 1, 2 or 5 × 10ⁿ,
/// about `count` of them; the last tick is the end of the axis.
pub fn nice_ticks(max: f64, count: usize) -> Vec<f64> {
    let max = if max.is_finite() && max > 0.0 {
        max
    } else {
        1.0
    };
    let raw = max / count.max(1) as f64;
    let power = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|m| m * power)
        .find(|s| *s >= raw)
        .unwrap_or(10.0 * power);
    let n = (max / step - 1e-9).ceil() as usize;
    (0..=n).map(|k| k as f64 * step).collect()
}

/// SVG path of a curve: `x(dose)`, `y(percent)` map to the plot.
pub fn curve_path(dvh: &Dvh, x: impl Fn(f64) -> f64, y: impl Fn(f64) -> f64) -> String {
    let mut path = String::new();
    for (i, (d, p)) in dvh.dose.iter().zip(&dvh.percent).enumerate() {
        path.push_str(&format!(
            "{}{:.1} {:.1}",
            if i == 0 { "M" } else { " L" },
            x(*d),
            y(*p)
        ));
    }
    path
}

/// The part of the chart shown: a dose range and a volume (%) range. The
/// whole chart is `DvhWindow::full`; a selection drawn on it zooms in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DvhWindow {
    pub dose: (f64, f64),
    pub percent: (f64, f64),
}

impl DvhWindow {
    /// The whole chart: doses up to `axis_end`, volumes 0 to 100 %.
    pub fn full(axis_end: f64) -> Self {
        Self {
            dose: (0.0, axis_end),
            percent: (0.0, 100.0),
        }
    }
}

/// Smallest side of a selection, in SVG user units, that zooms its axis: a
/// thinner selection keeps that axis as it is (a flat drag zooms the doses
/// only).
pub const MIN_SELECTION: f64 = 5.0;

/// Geometry of the chart in SVG user units: its size and margins around the
/// plot area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plot {
    pub width: f64,
    pub height: f64,
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

impl Plot {
    pub fn plot_width(&self) -> f64 {
        self.width - self.left - self.right
    }

    pub fn plot_height(&self) -> f64 {
        self.height - self.top - self.bottom
    }

    /// Abscissa of `dose` in `window`.
    pub fn x(&self, dose: f64, window: &DvhWindow) -> f64 {
        let (lo, hi) = window.dose;
        self.left + (dose - lo) / (hi - lo) * self.plot_width()
    }

    /// Ordinate of `percent` in `window`.
    pub fn y(&self, percent: f64, window: &DvhWindow) -> f64 {
        let (lo, hi) = window.percent;
        self.top + (hi - percent) / (hi - lo) * self.plot_height()
    }

    /// Dose at abscissa `x`.
    pub fn dose_at(&self, x: f64, window: &DvhWindow) -> f64 {
        let (lo, hi) = window.dose;
        lo + (x - self.left) / self.plot_width() * (hi - lo)
    }

    /// Volume (%) at ordinate `y`.
    pub fn percent_at(&self, y: f64, window: &DvhWindow) -> f64 {
        let (lo, hi) = window.percent;
        hi - (y - self.top) / self.plot_height() * (hi - lo)
    }

    /// `(x, y)` moved into the plot area.
    pub fn clamp(&self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            x.clamp(self.left, self.width - self.right),
            y.clamp(self.top, self.height - self.bottom),
        )
    }

    /// The window of the rectangle between `a` and `b` (SVG user units,
    /// clamped to the plot area) drawn on `window`; an axis whose side is
    /// thinner than `MIN_SELECTION` keeps its range, `None` when both are
    /// (a click, not a selection).
    pub fn select(&self, window: &DvhWindow, a: (f64, f64), b: (f64, f64)) -> Option<DvhWindow> {
        let (a, b) = (self.clamp(a), self.clamp(b));
        let wide = (a.0 - b.0).abs() >= MIN_SELECTION;
        let tall = (a.1 - b.1).abs() >= MIN_SELECTION;
        if !wide && !tall {
            return None;
        }
        let ordered = |p: f64, q: f64| if p <= q { (p, q) } else { (q, p) };
        let dose = if wide {
            ordered(self.dose_at(a.0, window), self.dose_at(b.0, window))
        } else {
            window.dose
        };
        let percent = if tall {
            ordered(self.percent_at(a.1, window), self.percent_at(b.1, window))
        } else {
            window.percent
        };
        Some(DvhWindow { dose, percent })
    }
}

/// Ticks of an axis between `lo` and `hi`: multiples of a step of 1, 2 or
/// 5 × 10ⁿ, about `count` of them, and that step.
pub fn ticks_between(lo: f64, hi: f64, count: usize) -> (Vec<f64>, f64) {
    let span = hi - lo;
    if !(span.is_finite() && span > 0.0) {
        return (vec![lo], 1.0);
    }
    let raw = span / count.max(1) as f64;
    let power = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|m| m * power)
        .find(|s| *s >= raw * (1.0 - 1e-9))
        .unwrap_or(10.0 * power);
    let first = (lo / step - 1e-9).ceil() as i64;
    let last = (hi / step + 1e-9).floor() as i64;
    let ticks = (first..=last).map(|k| k as f64 * step).collect();
    (ticks, step)
}

/// Label of tick `value` on an axis of step `step`: as many decimals as
/// the step needs (at most 4).
pub fn tick_label(value: f64, step: f64) -> String {
    let decimals = if step > 0.0 && step.is_finite() {
        (-(step.log10() + 1e-9).floor()).clamp(0.0, 4.0) as usize
    } else {
        0
    };
    // No « -0 » for a tick next to zero.
    let value = if value.abs() < step * 1e-6 {
        0.0
    } else {
        value
    };
    format!("{value:.decimals$}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, set_lang};
    use serde_json::json;

    fn dvh(max: f64) -> Dvh {
        Dvh {
            dose: vec![0.0, max / 2.0, max],
            percent: vec![100.0, 50.0, 0.0],
            stats: DvhStats {
                volume_cm3: Some(12.345),
                min: 0.0,
                mean: max / 2.0,
                max,
                d98: 1.0,
                d95: 2.0,
                d50: max / 2.0,
                d2: max,
            },
        }
    }

    #[test]
    fn ticks_are_round() {
        assert_eq!(nice_ticks(66.0, 6), vec![0.0, 20.0, 40.0, 60.0, 80.0]);
        assert_eq!(
            nice_ticks(100.0, 5),
            vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]
        );
        assert_eq!(
            nice_ticks(0.8, 4),
            vec![0.0, 0.2, 0.4, 0.6000000000000001, 0.8]
        );
        assert_eq!(nice_ticks(0.0, 4).last(), Some(&1.0));
    }

    #[test]
    fn curve_paths() {
        let path = curve_path(&dvh(10.0), |d| d * 10.0, |p| 100.0 - p);
        assert_eq!(path, "M0.0 0.0 L50.0 50.0 L100.0 100.0");
    }

    #[test]
    fn csv_of_the_statistics() {
        set_lang(Lang::Fr);
        let report = DvhReport {
            title: String::new(),
            subtitle: String::new(),
            source: DvhSource::Computed,
            view: DvhView::Table,
            unit: "Gy".into(),
            reference: None,
            rows: vec![
                DvhRow {
                    roi: Some(2),
                    name: "GTV;1".into(),
                    color: [255, 0, 0],
                    dvh: Ok(dvh(66.0)),
                },
                DvhRow {
                    roi: None,
                    name: "ROI 9".into(),
                    color: [0, 0, 0],
                    dvh: Err("HDV sans données".into()),
                },
            ],
        };
        assert_eq!(report.max_dose(), 66.0);
        assert_eq!(
            stats_csv(&report),
            "Structure;Volume (cm3);Dmin (Gy);Dmoy (Gy);Dmax (Gy);D98 (Gy);D95 (Gy);D50 (Gy);D2 (Gy)\n\
             \"GTV;1\";12.35;0.00;33.00;66.00;1.00;2.00;33.00;66.00\n\
             ROI 9;HDV sans données;;;;;;;\n"
        );
    }

    #[test]
    fn file_rows_take_the_names_of_the_referenced_structures() {
        set_lang(Lang::Fr);
        let dose = DicomJson::from_value(json!({"30040050": {"vr": "SQ", "Value": [
            {
                "30040060": {"vr": "SQ", "Value": [{"30060084": {"vr": "IS", "Value": [2]}}]},
                "30040001": {"vr": "CS", "Value": ["CUMULATIVE"]},
                "30040058": {"vr": "DS", "Value": [1, 10, 1, 5]}
            },
            {
                "30040060": {"vr": "SQ", "Value": [{"30060084": {"vr": "IS", "Value": [42]}}]},
                "30040001": {"vr": "CS", "Value": ["NATURAL"]},
                "30040058": {"vr": "DS", "Value": [1, 10]}
            }
        ]}}))
        .unwrap();
        let geometry = oxideviewer_core::rtstruct::StructureGeometry {
            rois: vec![oxideviewer_core::rtstruct::RoiGeometry {
                number: 2,
                name: "GTV".into(),
                color: [255, 0, 0],
                interpreted_type: None,
                status: RoiStatus::Shown,
                planes: vec![],
                lines: vec![],
                points: vec![],
                half_thickness: 1.0,
                bounds: None,
            }],
            ..Default::default()
        };
        let rows = file_rows(&dose, Some(&geometry));
        assert_eq!(
            (rows[0].name.as_str(), rows[0].color, rows[0].roi),
            ("GTV", [255, 0, 0], Some(2))
        );
        assert!(rows[0].dvh.is_ok());
        assert_eq!(rows[1].name, "ROI 42");
        assert_eq!(rows[1].dvh, Err("HDV de type non pris en charge".into()));
        // Without the structure set: numbers only.
        assert_eq!(file_rows(&dose, None)[0].name, "ROI 2");
        assert_eq!(computable(&geometry), Vec::<i32>::new());
    }

    const PLOT: Plot = Plot {
        width: 100.0,
        height: 60.0,
        left: 10.0,
        right: 10.0,
        top: 5.0,
        bottom: 5.0,
    };

    #[test]
    fn the_plot_maps_both_ways() {
        let full = DvhWindow::full(80.0);
        assert_eq!(PLOT.x(0.0, &full), 10.0);
        assert_eq!(PLOT.x(80.0, &full), 90.0);
        assert_eq!(PLOT.y(100.0, &full), 5.0);
        assert_eq!(PLOT.y(0.0, &full), 55.0);
        let zoom = DvhWindow {
            dose: (20.0, 40.0),
            percent: (50.0, 100.0),
        };
        assert_eq!(PLOT.x(30.0, &zoom), 50.0);
        assert_eq!(PLOT.y(75.0, &zoom), 30.0);
        assert_eq!(PLOT.dose_at(50.0, &zoom), 30.0);
        assert_eq!(PLOT.percent_at(30.0, &zoom), 75.0);
    }

    #[test]
    fn a_selection_zooms_on_its_rectangle() {
        let full = DvhWindow::full(80.0);
        // From (20 Gy, 80 %) to (60 Gy, 40 %), drawn either way.
        let a = (PLOT.x(20.0, &full), PLOT.y(80.0, &full));
        let b = (PLOT.x(60.0, &full), PLOT.y(40.0, &full));
        let zoom = PLOT.select(&full, a, b).unwrap();
        assert!((zoom.dose.0 - 20.0).abs() < 1e-9 && (zoom.dose.1 - 60.0).abs() < 1e-9);
        assert!((zoom.percent.0 - 40.0).abs() < 1e-9 && (zoom.percent.1 - 80.0).abs() < 1e-9);
        assert_eq!(PLOT.select(&full, b, a), Some(zoom));
        // A selection in the zoomed window zooms further.
        let again = PLOT.select(&zoom, (10.0, 5.0), (50.0, 30.0)).unwrap();
        assert!((again.dose.0 - 20.0).abs() < 1e-9 && (again.dose.1 - 40.0).abs() < 1e-9);
        assert!((again.percent.0 - 60.0).abs() < 1e-9 && (again.percent.1 - 80.0).abs() < 1e-9);
    }

    #[test]
    fn a_flat_selection_keeps_the_other_axis_and_a_click_is_none() {
        let full = DvhWindow::full(80.0);
        let flat = PLOT.select(&full, (30.0, 20.0), (70.0, 22.0)).unwrap();
        assert_eq!(flat.percent, (0.0, 100.0));
        assert!((flat.dose.0 - 20.0).abs() < 1e-9 && (flat.dose.1 - 60.0).abs() < 1e-9);
        let thin = PLOT.select(&full, (30.0, 10.0), (31.0, 50.0)).unwrap();
        assert_eq!(thin.dose, (0.0, 80.0));
        assert_eq!(PLOT.select(&full, (30.0, 20.0), (32.0, 22.0)), None);
        // Outside the plot: clamped to it.
        let out = PLOT.select(&full, (0.0, 0.0), (200.0, 200.0)).unwrap();
        assert_eq!(out, full);
    }

    #[test]
    fn ticks_between_bounds() {
        let (ticks, step) = ticks_between(0.0, 100.0, 5);
        assert_eq!(
            (ticks, step),
            (vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0], 20.0)
        );
        let (ticks, step) = ticks_between(52.3, 61.7, 6);
        assert_eq!(step, 2.0);
        assert_eq!(ticks, vec![54.0, 56.0, 58.0, 60.0]);
        let (ticks, step) = ticks_between(0.12, 0.31, 4);
        assert_eq!(step, 0.05);
        assert_eq!(ticks.len(), 4);
        assert_eq!(ticks_between(3.0, 3.0, 4).0, vec![3.0]);
        assert_eq!(tick_label(20.0, 20.0), "20");
        assert_eq!(tick_label(0.15000000000000002, 0.05), "0.15");
        assert_eq!(tick_label(55.5, 0.5), "55.5");
        assert_eq!(tick_label(-1e-12, 0.5), "0.0");
    }
}
