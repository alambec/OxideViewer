//! « Exporter en PNG » of the DVH dialog: the title, the chart as shown
//! (zoomed window, hidden curves left out) and the statistics table below
//! it, in one image. The chart is the dialog's SVG serialised with its
//! computed styles (as the viewport capture does for its layers); the
//! table is painted from the report, rows whose curve is hidden dimmed as
//! on screen; the dose objectives, when there are some, follow in a second
//! table with their verdicts.

use std::collections::BTreeSet;

use crate::dose_objectives::{ObjectiveRow, Verdict};
use crate::download::file_stem;
use crate::dvh::{DvhReport, stats_cells};
use crate::i18n::tr;

/// Text of the statistics table.
#[derive(Debug, Clone, PartialEq)]
pub struct TableText {
    /// « Structure » then the statistics, with the dose unit.
    pub header: Vec<String>,
    pub rows: Vec<RowText>,
}

/// One row of the table.
#[derive(Debug, Clone, PartialEq)]
pub struct RowText {
    pub color: [u8; 3],
    pub name: String,
    /// The statistics, or why there are none.
    pub cells: Result<Vec<String>, String>,
    /// Its curve is hidden.
    pub dimmed: bool,
}

/// The table of `report` as the dialog shows it; rows in `hidden` dimmed.
pub fn table_text(report: &DvhReport, hidden: &BTreeSet<usize>) -> TableText {
    let unit = &report.unit;
    let header = std::iter::once(tr("Structure").to_owned())
        .chain(
            [
                "Volume (cm³)",
                "Dmin",
                "Dmoy",
                "Dmax",
                "D98",
                "D95",
                "D50",
                "D2",
            ]
            .into_iter()
            .enumerate()
            .map(|(k, h)| {
                if k == 0 {
                    tr(h).to_owned()
                } else {
                    format!("{} ({unit})", tr(h))
                }
            }),
        )
        .collect();
    let rows = report
        .rows
        .iter()
        .enumerate()
        .map(|(i, row)| RowText {
            color: row.color,
            name: row.name.clone(),
            cells: match &row.dvh {
                Ok(dvh) => Ok(stats_cells(&dvh.stats)
                    .into_iter()
                    .map(|(_, v)| v)
                    .collect()),
                Err(e) => Err(e.clone()),
            },
            dimmed: hidden.contains(&i),
        })
        .collect();
    TableText { header, rows }
}

/// One objective of the second table.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectiveText {
    pub color: [u8; 3],
    /// Structure, objective, value, margin, verdict (with why).
    pub cells: [String; 5],
    pub verdict: Verdict,
    /// The curve of its structure is hidden.
    pub dimmed: bool,
}

/// Header of the objectives table.
pub fn objectives_header() -> [String; 5] {
    ["Structure", "Objectif", "Obtenu", "Marge", "Résultat"].map(|h| tr(h).to_owned())
}

/// The objectives table as the « Objectifs » tab shows it.
pub fn objectives_text(rows: &[ObjectiveRow], hidden: &BTreeSet<usize>) -> Vec<ObjectiveText> {
    rows.iter()
        .map(|o| ObjectiveText {
            color: o.color,
            cells: [
                o.structure.clone(),
                o.objective.to_string(),
                o.value_text(),
                o.margin_text(),
                o.verdict_text(),
            ],
            verdict: o.verdict(),
            dimmed: hidden.contains(&o.row),
        })
        .collect()
}

/// File name of the export: the report's title, `.png`.
pub fn png_name(report: &DvhReport) -> String {
    format!("{}.png", file_stem(&report.title, "hdv"))
}

/// Left edge of each column of widths `widths`, `padding` on both sides of
/// each, from `x0`; and the total width.
pub fn column_lefts(widths: &[f64], padding: f64, x0: f64) -> (Vec<f64>, f64) {
    let mut lefts = Vec::with_capacity(widths.len());
    let mut x = x0;
    for w in widths {
        lefts.push(x);
        x += w + 2.0 * padding;
    }
    (lefts, x - x0)
}

/// Width of the colour swatch before a structure name, and the gap after it
/// (CSS pixels).
pub const SWATCH: f64 = 10.0;
pub const SWATCH_GAP: f64 = 8.0;

#[cfg(target_arch = "wasm32")]
pub use browser::export;

#[cfg(target_arch = "wasm32")]
mod browser {
    use std::collections::BTreeSet;

    use wasm_bindgen::{JsCast, JsValue};
    use web_sys::{CanvasRenderingContext2d, HtmlCanvasElement};

    use super::{
        SWATCH, SWATCH_GAP, column_lefts, objectives_header, objectives_text, png_name, table_text,
    };
    use crate::capture::{load_image, style_of, svg_data_url};
    use crate::dose_objectives::{ObjectiveRow, Verdict};
    use crate::dvh::DvhReport;
    use crate::i18n::tr;

    const PAD: f64 = 20.0;
    const CELL_PAD: f64 = 8.0;
    const ROW: f64 = 26.0;
    const TABLE_FONT: f64 = 12.0;

    /// Saves the PNG of `report` as the open DVH dialog shows it.
    pub async fn export(
        report: DvhReport,
        hidden: BTreeSet<usize>,
        objectives: Vec<ObjectiveRow>,
    ) -> Result<(), JsValue> {
        let window = web_sys::window().ok_or("no window")?;
        let document = window.document().ok_or("no document")?;
        let dialog = document
            .query_selector("[data-testid='dvh-dialog']")?
            .ok_or("no DVH dialog")?;
        let style = style_of(&window, &dialog)?;
        let var = |name: &str, fallback: &str| {
            style
                .get_property_value(name)
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| fallback.to_owned())
        };
        let background = var("--bg-deep", "#090c29");
        let panel = var("--panel", "#151a3b");
        let line = var("--panel-light", "#1f2552");
        let text = var("--text", "#e1e1e1");
        let dim = var("--text-dim", "#9aa0c3");
        let warning = var("--warning", "#f5b342");
        let success = var("--success", "#5fd39a");
        let danger = var("--danger", "#f16a6a");
        let family = style
            .get_property_value("font-family")
            .unwrap_or_else(|_| "sans-serif".into());
        let font = |size: f64, weight: &str| format!("{weight} {size}px {family}");

        // The chart as shown, when there is one.
        let chart = match dialog.query_selector("[data-testid='dvh-chart']")? {
            Some(svg) => {
                let rect = svg.get_bounding_client_rect();
                let image = load_image(&svg_data_url(&window, &svg, &rect)?).await?;
                Some((image, rect.width(), rect.height()))
            }
            None => None,
        };

        let out: HtmlCanvasElement = document.create_element("canvas")?.dyn_into()?;
        let ctx: CanvasRenderingContext2d =
            out.get_context("2d")?.ok_or("no 2d context")?.dyn_into()?;

        // Column widths from the texts.
        let table = table_text(&report, &hidden);
        let columns = table.header.len();
        let mut widths = vec![0.0f64; columns];
        ctx.set_font(&font(TABLE_FONT, "500"));
        for (k, h) in table.header.iter().enumerate() {
            widths[k] = widths[k].max(ctx.measure_text(h)?.width());
        }
        ctx.set_font(&font(TABLE_FONT, "400"));
        let mut errors = 0.0f64;
        for row in &table.rows {
            widths[0] = widths[0].max(ctx.measure_text(&row.name)?.width() + SWATCH + SWATCH_GAP);
            match &row.cells {
                Ok(cells) => {
                    for (k, c) in cells.iter().enumerate() {
                        widths[k + 1] = widths[k + 1].max(ctx.measure_text(c)?.width());
                    }
                }
                Err(e) => errors = errors.max(ctx.measure_text(e)?.width()),
            }
        }
        let (_, numbers) = column_lefts(&widths[1..], CELL_PAD, 0.0);
        if errors + 2.0 * CELL_PAD > numbers {
            widths[columns - 1] += errors + 2.0 * CELL_PAD - numbers;
        }
        let (chart_w, chart_h) = chart.as_ref().map_or((0.0, 0.0), |(_, w, h)| (*w, *h));
        // As wide as the chart: the name column takes the rest.
        let (_, natural) = column_lefts(&widths, CELL_PAD, PAD);
        if natural < chart_w {
            widths[0] += chart_w - natural;
        }
        let (lefts, table_width) = column_lefts(&widths, CELL_PAD, PAD);

        // The objectives table, as wide as the statistics.
        let goals = objectives_text(&objectives, &hidden);
        let goals_header = objectives_header();
        let mut goal_widths = [0.0f64; 5];
        ctx.set_font(&font(TABLE_FONT, "500"));
        for (k, h) in goals_header.iter().enumerate() {
            goal_widths[k] = goal_widths[k].max(ctx.measure_text(h)?.width());
        }
        ctx.set_font(&font(TABLE_FONT, "400"));
        for goal in &goals {
            for (k, c) in goal.cells.iter().enumerate() {
                let extra = if k == 0 { SWATCH + SWATCH_GAP } else { 0.0 };
                goal_widths[k] = goal_widths[k].max(ctx.measure_text(c)?.width() + extra);
            }
        }
        let (_, goals_natural) = column_lefts(&goal_widths, CELL_PAD, PAD);
        if goals_natural < table_width {
            goal_widths[0] += table_width - goals_natural;
        }
        let (goal_lefts, goals_width) = column_lefts(&goal_widths, CELL_PAD, PAD);

        let width = chart_w.max(table_width).max(goals_width).max(360.0) + 2.0 * PAD;
        let title_h = 20.0;
        let subtitle_h = if report.subtitle.is_empty() {
            0.0
        } else {
            18.0
        };
        let chart_top = PAD + title_h + subtitle_h + 10.0;
        let table_top = chart_top + if chart.is_some() { chart_h + 14.0 } else { 0.0 };
        let goals_top = table_top + ROW * (table.rows.len() + 1) as f64 + 18.0;
        let height = if goals.is_empty() {
            table_top + ROW * (table.rows.len() + 1) as f64 + PAD
        } else {
            goals_top + 22.0 + ROW * (goals.len() + 1) as f64 + PAD
        };

        let scale = window.device_pixel_ratio().clamp(2.0, 3.0);
        out.set_width((width * scale).ceil() as u32);
        out.set_height((height * scale).ceil() as u32);
        ctx.scale(scale, scale)?;
        ctx.set_fill_style_str(&background);
        ctx.fill_rect(0.0, 0.0, width, height);

        // Title and subtitle.
        ctx.set_text_baseline("middle");
        ctx.set_text_align("left");
        ctx.set_fill_style_str(&text);
        ctx.set_font(&font(16.0, "600"));
        ctx.fill_text(&report.title, PAD, PAD + title_h / 2.0)?;
        if subtitle_h > 0.0 {
            ctx.set_fill_style_str(&dim);
            ctx.set_font(&font(12.0, "400"));
            ctx.fill_text(&report.subtitle, PAD, PAD + title_h + subtitle_h / 2.0)?;
        }

        // The chart, on its panel.
        if let Some((image, w, h)) = &chart {
            ctx.set_fill_style_str(&panel);
            ctx.fill_rect(PAD, chart_top, *w, *h);
            ctx.draw_image_with_html_image_element_and_dw_and_dh(image, PAD, chart_top, *w, *h)?;
            ctx.set_stroke_style_str(&line);
            ctx.set_line_width(1.0);
            ctx.stroke_rect(PAD + 0.5, chart_top + 0.5, w - 1.0, h - 1.0);
        }

        // The table.
        let separator = |y: f64| {
            ctx.set_stroke_style_str(&line);
            ctx.set_line_width(1.0);
            ctx.begin_path();
            ctx.move_to(PAD, y + 0.5);
            ctx.line_to(PAD + table_width, y + 0.5);
            ctx.stroke();
        };
        let cell = |content: &str, k: usize, y: f64| -> Result<(), JsValue> {
            if k == 0 {
                ctx.set_text_align("left");
                ctx.fill_text(content, lefts[0] + CELL_PAD, y)
            } else {
                ctx.set_text_align("right");
                ctx.fill_text(content, lefts[k] + CELL_PAD + widths[k], y)
            }
        };
        ctx.set_font(&font(TABLE_FONT, "500"));
        ctx.set_fill_style_str(&dim);
        for (k, h) in table.header.iter().enumerate() {
            cell(h, k, table_top + ROW / 2.0)?;
        }
        separator(table_top + ROW);
        ctx.set_font(&font(TABLE_FONT, "400"));
        for (i, row) in table.rows.iter().enumerate() {
            let top = table_top + ROW * (i + 1) as f64;
            let mid = top + ROW / 2.0;
            ctx.set_global_alpha(if row.dimmed { 0.45 } else { 1.0 });
            let [r, g, b] = row.color;
            ctx.set_fill_style_str(&format!("rgb({r}, {g}, {b})"));
            ctx.fill_rect(lefts[0] + CELL_PAD, mid - SWATCH / 2.0, SWATCH, SWATCH);
            ctx.set_fill_style_str(&text);
            ctx.set_text_align("left");
            ctx.fill_text(&row.name, lefts[0] + CELL_PAD + SWATCH + SWATCH_GAP, mid)?;
            match &row.cells {
                Ok(cells) => {
                    for (k, c) in cells.iter().enumerate() {
                        cell(c, k + 1, mid)?;
                    }
                }
                Err(e) => {
                    ctx.set_fill_style_str(&warning);
                    ctx.set_text_align("left");
                    ctx.fill_text(e, lefts[1] + CELL_PAD, mid)?;
                }
            }
            ctx.set_global_alpha(1.0);
            separator(top + ROW);
        }

        // The objectives.
        if !goals.is_empty() {
            ctx.set_text_align("left");
            ctx.set_fill_style_str(&text);
            ctx.set_font(&font(13.0, "600"));
            ctx.fill_text(tr("Objectifs de dose"), PAD, goals_top + 8.0)?;
            let top = goals_top + 22.0;
            let goal_separator = |y: f64| {
                ctx.set_stroke_style_str(&line);
                ctx.set_line_width(1.0);
                ctx.begin_path();
                ctx.move_to(PAD, y + 0.5);
                ctx.line_to(PAD + goals_width, y + 0.5);
                ctx.stroke();
            };
            // Value and margin right-aligned, as on screen.
            let goal_cell = |content: &str, k: usize, y: f64| -> Result<(), JsValue> {
                if k == 2 || k == 3 {
                    ctx.set_text_align("right");
                    ctx.fill_text(content, goal_lefts[k] + CELL_PAD + goal_widths[k], y)
                } else {
                    ctx.set_text_align("left");
                    ctx.fill_text(content, goal_lefts[k] + CELL_PAD, y)
                }
            };
            ctx.set_font(&font(TABLE_FONT, "500"));
            ctx.set_fill_style_str(&dim);
            for (k, h) in goals_header.iter().enumerate() {
                goal_cell(h, k, top + ROW / 2.0)?;
            }
            goal_separator(top + ROW);
            ctx.set_font(&font(TABLE_FONT, "400"));
            for (i, goal) in goals.iter().enumerate() {
                let row_top = top + ROW * (i + 1) as f64;
                let mid = row_top + ROW / 2.0;
                ctx.set_global_alpha(if goal.dimmed { 0.45 } else { 1.0 });
                let [r, g, b] = goal.color;
                ctx.set_fill_style_str(&format!("rgb({r}, {g}, {b})"));
                ctx.fill_rect(goal_lefts[0] + CELL_PAD, mid - SWATCH / 2.0, SWATCH, SWATCH);
                ctx.set_fill_style_str(&text);
                ctx.set_text_align("left");
                ctx.fill_text(
                    &goal.cells[0],
                    goal_lefts[0] + CELL_PAD + SWATCH + SWATCH_GAP,
                    mid,
                )?;
                for (k, cell) in goal.cells.iter().enumerate().take(4).skip(1) {
                    goal_cell(cell, k, mid)?;
                }
                ctx.set_fill_style_str(match goal.verdict {
                    Verdict::Passed => &success,
                    Verdict::Failed => &danger,
                    Verdict::NotEvaluable => &dim,
                });
                ctx.set_font(&font(TABLE_FONT, "600"));
                goal_cell(&goal.cells[4], 4, mid)?;
                ctx.set_font(&font(TABLE_FONT, "400"));
                ctx.set_global_alpha(1.0);
                goal_separator(row_top + ROW);
            }
        }

        crate::capture::save_png(&out.to_data_url_with_type("image/png")?, png_name(&report)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvh::{DvhRow, DvhSource, DvhView};
    use crate::i18n::{Lang, set_lang};
    use oxideviewer_core::dvh::{Dvh, DvhStats};

    fn report() -> DvhReport {
        DvhReport {
            title: "HDV calculés".into(),
            subtitle: "Dose · Structures".into(),
            source: DvhSource::Computed,
            view: DvhView::Chart,
            unit: "Gy".into(),
            reference: None,
            rows: vec![
                DvhRow {
                    roi: Some(2),
                    name: "GTV".into(),
                    color: [255, 0, 0],
                    dvh: Ok(Dvh {
                        dose: vec![0.0, 66.0],
                        percent: vec![100.0, 0.0],
                        stats: DvhStats {
                            volume_cm3: Some(113.1),
                            min: 50.0,
                            mean: 54.75,
                            max: 65.0,
                            d98: 51.0,
                            d95: 52.0,
                            d50: 54.1,
                            d2: 63.0,
                        },
                    }),
                },
                DvhRow {
                    roi: None,
                    name: "ROI 9".into(),
                    color: [0, 0, 255],
                    dvh: Err("HDV sans données".into()),
                },
            ],
        }
    }

    #[test]
    fn the_table_reads_as_in_the_dialog() {
        set_lang(Lang::Fr);
        let table = table_text(&report(), &BTreeSet::from([1]));
        assert_eq!(table.header.len(), 9);
        assert_eq!(table.header[0], "Structure");
        assert_eq!(table.header[1], "Volume (cm³)");
        assert_eq!(table.header[3], "Dmoy (Gy)");
        assert_eq!(table.rows[0].name, "GTV");
        assert_eq!(
            table.rows[0].cells.as_ref().unwrap()[..3],
            ["113.10".to_owned(), "50.00".into(), "54.75".into()]
        );
        assert!(!table.rows[0].dimmed);
        assert_eq!(table.rows[1].cells, Err("HDV sans données".into()));
        assert!(table.rows[1].dimmed);
    }

    #[test]
    fn the_objectives_read_as_in_the_tab() {
        use crate::dose_objectives::{UserObjective, objective_rows};
        set_lang(Lang::Fr);
        let user = [
            UserObjective {
                structure: "GTV".into(),
                objective: "Dmax<60Gy".into(),
            },
            UserObjective {
                structure: "ROI 9".into(),
                objective: "Dmean<10Gy".into(),
            },
        ];
        let rows = objective_rows(&report(), &[], &user);
        let text = objectives_text(&rows, &BTreeSet::from([1]));
        assert_eq!(objectives_header()[2], "Obtenu");
        assert_eq!(
            text[0].cells,
            [
                "GTV".to_owned(),
                "Dmax < 60 Gy".into(),
                "65.00 Gy".into(),
                "-5.00 Gy".into(),
                "Non conforme".into()
            ]
        );
        assert_eq!(text[0].verdict, Verdict::Failed);
        assert!(!text[0].dimmed);
        assert_eq!(text[1].verdict, Verdict::NotEvaluable);
        assert!(text[1].dimmed);
    }

    #[test]
    fn names_and_columns() {
        assert_eq!(png_name(&report()), "HDV_calculés.png");
        let (lefts, width) = column_lefts(&[10.0, 20.0, 5.0], 4.0, 100.0);
        assert_eq!(lefts, vec![100.0, 118.0, 146.0]);
        assert_eq!(width, 59.0);
    }
}
