//! "Mesures" tab: annotations of the open studies, with jump, rename, delete
//! and CSV export, under the key images section its caller gives
//! (`children`); grouped by study when several are open (BF-06).

use leptos::prelude::*;
use oxideviewer_core::annotation::{AnnotationKind, Unplaced};

use crate::annotations::{Annotation, AnnotationStore};
use crate::app::WriteAccess;
use crate::components::status_message::StatusMessage;
use crate::download::{DownloadFile, save};
use crate::i18n::{Lang, lang, tr, translate};
use crate::measure_values::Measured;
use crate::studies::{StudyTag, sections};

pub fn kind_name(kind: AnnotationKind) -> &'static str {
    match kind {
        AnnotationKind::Length => "Longueur",
        AnnotationKind::Angle => "Angle",
        AnnotationKind::EllipseRoi => "Ellipse",
        AnnotationKind::RectangleRoi => "Rectangle",
        AnnotationKind::Probe => "Sonde",
        AnnotationKind::Arrow => "Flèche",
        AnnotationKind::CobbAngle => "Angle de Cobb",
        AnnotationKind::PolygonRoi => "Polygone",
        AnnotationKind::FreehandRoi => "Main levée",
        AnnotationKind::Polyline => "Polyligne",
    }
}

/// Why a measurement read back from a report is on no image.
pub fn unplaced_text(why: Unplaced) -> &'static str {
    match why {
        Unplaced::NoSeries => tr("non placée : aucune série de son repère patient dans l'étude"),
        Unplaced::NoPlane => {
            tr("non placée : sur aucune coupe, et ses points ne forment pas un plan")
        }
        Unplaced::Outside => tr("non placée : hors des séries de son repère patient"),
    }
}

/// Header of the CSV, in French (translated with the rest of the texts).
const CSV_HEADER: &str = "id;type;libellé;série;coupe;valeur;unité;moyenne;écart-type;min;max;aire_mm2;suv_max;dose_max_gy";

/// Name of the CSV file, in French.
const CSV_FILE: &str = "oxideviewer-mesures.csv";

/// CSV (semicolon-separated, as spreadsheets expect in French, German and
/// Italian locales) in `lang`: header and kinds translated, then the text shown and
/// the numbers of `MeasureNumbers` with a decimal point whatever the
/// language. Text fields are escaped (`crate::format::csv_field`) so a label
/// loaded from a report on the PACS cannot inject a spreadsheet formula or a
/// cell break.
pub fn measurements_csv(rows: &[(Annotation, Measured)], lang: Lang) -> String {
    csv_of(rows, None, lang)
}

/// Header of the study column, added when several studies are open.
const CSV_STUDY: &str = "examen";

/// [`measurements_csv`] with a last column naming each row's study
/// (`studies[i]`: role and date of row `i`'s study, « Antérieur du
/// 30/10/2025 »), when several studies are open (BF-06); with one, the CSV
/// stays [`measurements_csv`]'s, column for column.
pub fn measurements_csv_by_study(
    rows: &[(Annotation, Measured)],
    studies: &[String],
    lang: Lang,
) -> String {
    csv_of(rows, Some(studies), lang)
}

fn csv_of(rows: &[(Annotation, Measured)], studies: Option<&[String]>, lang: Lang) -> String {
    use crate::format::csv_field;
    let mut csv = translate(lang, CSV_HEADER).to_owned();
    if studies.is_some() {
        csv.push(';');
        csv.push_str(translate(lang, CSV_STUDY));
    }
    csv.push('\n');
    for (i, (a, measured)) in rows.iter().enumerate() {
        csv.push_str(&format!(
            "{};{};{};{};{};{};{}",
            a.id,
            csv_field(translate(lang, kind_name(a.kind))),
            csv_field(&a.label),
            csv_field(&a.series_uid),
            a.slice + 1,
            csv_field(&measured.text),
            measured.numbers.cells().join(";"),
        ));
        if let Some(studies) = studies {
            csv.push(';');
            csv.push_str(&csv_field(studies.get(i).map_or("", String::as_str)));
        }
        csv.push('\n');
    }
    csv
}

fn download(name: &str, content: String) {
    let file = DownloadFile {
        name: name.to_owned(),
        mime: "text/csv;charset=utf-8",
        data: content.into_bytes(),
    };
    leptos::task::spawn_local(async move {
        if let Err(e) = save(vec![file]).await {
            leptos::logging::warn!("mesures non enregistrées : {e}");
        }
    });
}

#[component]
pub fn MeasurementsPanel(
    annotations: AnnotationStore,
    /// Measurement text and numbers of an annotation.
    measured: Callback<Annotation, Measured>,
    /// Shows the slice of an annotation in the active viewport.
    on_jump: Callback<Annotation>,
    /// Saves the measurements to the PACS as a DICOM SR.
    on_save_sr: Callback<()>,
    /// Outcome of the last save or load: `Ok(message)` or `Err(message)`.
    status: RwSignal<Option<Result<String, String>>>,
    busy: RwSignal<bool>,
    /// The study of an annotation, only when several studies are open
    /// (tracked; BF-06): the list is then grouped by study and the CSV names
    /// each row's.
    #[prop(optional)]
    study_of: Option<Callback<Annotation, Option<StudyTag>>>,
    /// Shown at the top of the tab: the « Images clés » section (BF-26).
    #[prop(optional)]
    children: Option<Children>,
) -> impl IntoView {
    // Without the write scope, sending to the PACS is greyed out.
    let writable = WriteAccess::current();
    let rows = move || -> Vec<(Annotation, Measured)> {
        annotations
            .list
            .get()
            .into_iter()
            .map(|a| {
                let mut measured = measured.run(a.clone());
                if measured.text.is_empty() {
                    measured.text = "—".to_owned();
                }
                (a, measured)
            })
            .collect()
    };
    view! {
        <section class="measurements-panel" data-testid="measurements-panel">
            {children.map(|c| c())}
            <h2>{move || tr("Mesures")}</h2>
            {move || {
                let selected = annotations.selected.get();
                let rows = rows();
                let tags: Vec<Option<StudyTag>> = rows
                    .iter()
                    .map(|(a, _)| study_of.and_then(|f| f.run(a.clone())))
                    .collect();
                if tags.iter().all(Option::is_none) {
                    return view! {
                        <ul class="measurements">
                            {rows.into_iter().map(|(a, m)| row_view(annotations, on_jump, selected, a, m)).collect_view()}
                        </ul>
                    }
                    .into_any();
                }
                // Several studies open: a section per study, the current first.
                let tagged: Vec<_> = rows.into_iter().zip(tags).collect();
                sections(tagged, |(_, t)| t.clone())
                    .into_iter()
                    .map(|(tag, rows)| {
                        let (uid, name) = tag.map_or_else(
                            || (String::new(), tr("Hors des examens ouverts").to_owned()),
                            |t| (t.uid, t.name),
                        );
                        view! {
                            <h3 class="measurements-study" data-testid=format!("measurements-study-{uid}")>{name}</h3>
                            <ul class="measurements" data-study-uid=uid>
                                {rows.into_iter().map(|((a, m), _)| row_view(annotations, on_jump, selected, a, m)).collect_view()}
                            </ul>
                        }
                    })
                    .collect_view()
                    .into_any()
            }}
            {move || {
                annotations
                    .list
                    .with(Vec::is_empty)
                    .then(|| view! { <p class="hint" data-testid="measurements-empty">{move || tr("Aucune mesure.")}</p> })
            }}
            <button
                data-testid="export-csv"
                disabled=move || annotations.list.with(Vec::is_empty)
                on:click=move |_| {
                    let lang = lang();
                    let rows = rows();
                    let tags: Vec<Option<StudyTag>> = rows
                        .iter()
                        .map(|(a, _)| study_of.and_then(|f| f.run(a.clone())))
                        .collect();
                    let csv = if tags.iter().all(Option::is_none) {
                        measurements_csv(&rows, lang)
                    } else {
                        let names: Vec<String> =
                            tags.into_iter().map(|t| t.map(|t| t.name).unwrap_or_default()).collect();
                        measurements_csv_by_study(&rows, &names, lang)
                    };
                    download(translate(lang, CSV_FILE), csv);
                }
            >
                {move || tr("Exporter en CSV")}
            </button>
            <button
                class="primary"
                data-testid="save-sr"
                title=move || tr(if writable {
                    "Enregistre les mesures sur le PACS (DICOM SR, TID 1500)"
                } else {
                    "Album en lecture seule"
                })
                disabled=move || !writable || busy.get() || annotations.list.with(Vec::is_empty)
                on:click=move |_| on_save_sr.run(())
            >
                {move || tr(if busy.get() { "Envoi…" } else { "Enregistrer sur le PACS (SR)" })}
            </button>
            <StatusMessage status=status testid="sr-status" />
        </section>
    }
}

/// One row of the list: kind, label, value (a jump) or why it is on no
/// image, delete.
fn row_view(
    annotations: AnnotationStore,
    on_jump: Callback<Annotation>,
    selected: Option<u32>,
    a: Annotation,
    measured: Measured,
) -> impl IntoView {
    let id = a.id;
    let jump = a.clone();
    view! {
        <li class="measurement-row" class:selected=selected == Some(id) data-testid="measurement-row">
            <span class="measurement-kind">{tr(kind_name(a.kind))}</span>
            <input
                type="text"
                data-testid="measurement-label"
                placeholder=move || tr("Libellé")
                prop:value=a.label.clone()
                on:change=move |ev| annotations.rename(id, event_target_value(&ev))
            />
            {match a.unplaced {
                // Read back on no image: said, no jump.
                Some(why) => view! {
                    <span
                        class="measurement-value measurement-unplaced"
                        data-testid="measurement-unplaced"
                    >
                        {unplaced_text(why)}
                    </span>
                }
                .into_any(),
                None => view! {
                    <button
                        class="measurement-value"
                        data-testid="measurement-value"
                        title=move || tr("Afficher la coupe")
                        on:click=move |_| {
                            annotations.selected.set(Some(id));
                            on_jump.run(jump.clone());
                        }
                    >
                        {measured.text}
                    </button>
                }
                .into_any(),
            }}
            <button
                class="icon"
                data-testid="measurement-delete"
                title=move || tr("Supprimer")
                on:click=move |_| annotations.remove(id)
            >
                "✕"
            </button>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure_values::MeasureNumbers;
    use oxideviewer_core::geometry::Vec3;

    fn length(id: u32, slice: usize, label: &str) -> Annotation {
        Annotation {
            id,
            kind: AnnotationKind::Length,
            series_uid: "1.2".into(),
            sop_uid: "1.2.3".into(),
            frame: 1,
            slice,
            points: vec![Vec3::default(), Vec3::default()],
            label: label.into(),
            ..Default::default()
        }
    }

    fn text(t: &str) -> Measured {
        Measured {
            text: t.into(),
            numbers: MeasureNumbers::default(),
        }
    }

    #[test]
    fn csv_has_header_and_escapes_separators() {
        let csv = measurements_csv(&[(length(3, 32, "a;b"), text("50.0 mm"))], Lang::Fr);
        // The label `a;b` is quoted so its `;` cannot start a new cell.
        assert_eq!(
            csv,
            "id;type;libellé;série;coupe;valeur;unité;moyenne;écart-type;min;max;aire_mm2;suv_max;dose_max_gy\n\
             3;Longueur;\"a;b\";1.2;33;50.0 mm;;;;;;;;\n"
        );
    }

    #[test]
    fn csv_names_each_rows_study_only_when_several_are_open() {
        let rows = [
            (length(1, 32, ""), text("50.0 mm")),
            (length(2, 12, ""), text("40.0 mm")),
        ];
        let one = measurements_csv(&rows, Lang::Fr);
        let several = measurements_csv_by_study(
            &rows,
            &["Courant".into(), "Antérieur du 30/10/2025".into()],
            Lang::Fr,
        );
        let lines: Vec<&str> = several.lines().collect();
        let first: Vec<&str> = one.lines().collect();
        assert_eq!(lines[0], format!("{};examen", first[0]));
        assert_eq!(lines[1], format!("{};Courant", first[1]));
        assert_eq!(lines[2], format!("{};Antérieur du 30/10/2025", first[2]));
        assert!(measurements_csv_by_study(&rows, &[], Lang::En)
            .starts_with("id;type;label;series;slice;value;unit;mean;std;min;max;area_mm2;suv_max;dose_max_gy;study\n"));
    }

    #[test]
    fn csv_defuses_a_formula_label() {
        let a = length(1, 0, "=HYPERLINK(\"http://evil\")");
        let csv = measurements_csv(&[(a, text("50.0 mm"))], Lang::En);
        // Quoted (holds a quote) and prefixed with `'` (starts with `=`).
        assert!(
            csv.contains("\"'=HYPERLINK(\"\"http://evil\"\")\""),
            "{csv}"
        );
    }

    #[test]
    fn csv_header_follows_the_language() {
        let header = |lang| {
            measurements_csv(&[], lang)
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(
            header(Lang::En),
            "id;type;label;series;slice;value;unit;mean;std;min;max;area_mm2;suv_max;dose_max_gy"
        );
        assert_eq!(
            header(Lang::De),
            "id;Typ;Beschriftung;Serie;Schicht;Wert;Einheit;Mittelwert;Standardabweichung;Min;Max;Fläche_mm2;SUV_max;Dosis_max_Gy"
        );
        assert!(header(Lang::Fr).starts_with("id;type;libellé;série;coupe;valeur;"));
        // The separator stays `;` in every language.
        for lang in Lang::ALL {
            assert_eq!(header(lang).split(';').count(), 14, "{lang:?}");
        }
        assert_eq!(
            translate(Lang::En, CSV_FILE),
            "oxideviewer-measurements.csv"
        );
        assert_eq!(translate(Lang::De, CSV_FILE), "oxideviewer-messungen.csv");
        assert_eq!(translate(Lang::Fr, CSV_FILE), "oxideviewer-mesures.csv");
    }

    #[test]
    fn csv_kind_names_are_translated() {
        let mut cobb = length(2, 0, "");
        cobb.kind = AnnotationKind::CobbAngle;
        let rows = [
            (length(1, 0, ""), text("5.0 mm")),
            (cobb, text("Cobb 53.1°")),
        ];
        let kinds = |lang| -> Vec<String> {
            measurements_csv(&rows, lang)
                .lines()
                .skip(1)
                .map(|l| l.split(';').nth(1).unwrap_or_default().to_owned())
                .collect()
        };
        assert_eq!(kinds(Lang::En), ["Length", "Cobb angle"]);
        assert_eq!(kinds(Lang::De), ["Länge", "Cobb-Winkel"]);
        assert_eq!(kinds(Lang::Fr), ["Longueur", "Angle de Cobb"]);
    }

    #[test]
    fn csv_has_standard_deviation_and_unit_columns() {
        let mut roi = length(4, 32, "Sphère");
        roi.kind = AnnotationKind::EllipseRoi;
        let measured = Measured {
            text: "A 3.1 cm² · mean 300.0 ± 0.0 HU · min 300 · max 300".into(),
            numbers: MeasureNumbers {
                unit: Some("HU".into()),
                mean: Some(300.0),
                std: Some(0.0),
                min: Some(300.0),
                max: Some(300.0),
                area_mm2: Some(314.159_265),
                suv_max: Some(3.25),
                dose_max_gy: None,
            },
        };
        // German: still a decimal point, never a comma.
        let csv = measurements_csv(&[(roi, measured)], Lang::De);
        let row = csv.lines().nth(1).unwrap_or_default();
        assert_eq!(
            row,
            "4;Ellipse;Sphère;1.2;33;A 3.1 cm² · mean 300.0 ± 0.0 HU · min 300 · max 300;HU;300;0;300;300;314.1593;3.25;"
        );
    }
}
