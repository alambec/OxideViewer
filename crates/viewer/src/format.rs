//! Display formatting of DICOM values.

pub use oxideviewer_core::overlay::{format_da, format_person_name};

/// One CSV field, safe for a spreadsheet. A value from the PACS (measurement
/// label, structure name) could start with `=`, `+`, `-`, `@`, a tab or a
/// carriage return, which Excel and LibreOffice treat as a formula; such a
/// field is prefixed with a single quote so it stays text. The field is then
/// quoted (RFC 4180) when it holds the separator `;`, a quote, or a newline,
/// so it can never break out of its cell.
pub fn csv_field(value: &str) -> String {
    let dangerous = value.starts_with(['=', '+', '-', '@', '\t', '\r']);
    let body = if dangerous {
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

/// HTML date input value `YYYY-MM-DD` → DICOM `YYYYMMDD`.
pub fn input_date_to_da(value: &str) -> Option<String> {
    let digits: String = value.trim().split('-').collect();
    let well_formed =
        value.trim().len() == 10 && digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_digit());
    well_formed.then_some(digits)
}

/// Pixel value under the pointer, in modality units: Hounsfield units for a
/// CT (`40 HU`, rounded), else the number itself (integers without
/// decimals, others with up to two).
pub fn pixel_value_text(value: f32, modality: &str) -> String {
    if modality.trim().eq_ignore_ascii_case("CT") {
        let hu = value.round();
        // No « -0 HU ».
        let hu = if hu == 0.0 { 0.0 } else { hu };
        return format!("{hu:.0} HU");
    }
    if value.fract() == 0.0 && value.abs() < 1e9 {
        return format!("{value:.0}");
    }
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Value under the pointer of a slab image (BF-04): the projected value, suffixed with its
/// mode (`mode_word`: « MIP », « MinIP », « moy. »), `300 HU (MIP)`. A mean is not a value
/// of the image: on a CT it keeps one decimal, `-181.8 HU (moy.)`.
pub fn slab_value_text(value: f32, modality: &str, mean: bool, mode_word: &str) -> String {
    let text = if mean && modality.trim().eq_ignore_ascii_case("CT") {
        let tenth = (value * 10.0).round() / 10.0;
        // No « -0.0 HU ».
        let tenth = if tenth == 0.0 { 0.0 } else { tenth };
        format!("{tenth:.1} HU")
    } else {
        pixel_value_text(value, modality)
    };
    format!("{text} ({mode_word})")
}

/// The colour under the pointer of a colour image, as the image holds it
/// (before brightness, contrast and inversion): `R 191 V 191 B 0`, then
/// for a palette image the pixel's value (`index`: the word and the value),
/// `R 191 V 191 B 0 (indice 812)`.
pub fn colour_probe_text(rgb: [u8; 3], index: Option<(&str, i32)>) -> String {
    let colour = oxideviewer_core::slide_measure::format_rgb(rgb);
    match index {
        Some((word, value)) => format!("{colour} ({word} {value})"),
        None => colour,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_probe_text() {
        assert_eq!(
            super::colour_probe_text([191, 191, 0], None),
            "R 191 V 191 B 0"
        );
    }

    #[test]
    fn palette_probe_text() {
        assert_eq!(
            super::colour_probe_text([0, 0, 191], Some(("indice", 812))),
            "R 0 V 0 B 191 (indice 812)"
        );
    }

    #[test]
    fn pixel_values_are_hounsfield_units_on_a_ct() {
        assert_eq!(pixel_value_text(40.0, "CT"), "40 HU");
        assert_eq!(pixel_value_text(-999.6, "ct"), "-1000 HU");
        assert_eq!(pixel_value_text(-0.3, "CT"), "0 HU");
        assert_eq!(pixel_value_text(1234.0, "MR"), "1234");
        assert_eq!(pixel_value_text(12.5, "MR"), "12.5");
        assert_eq!(pixel_value_text(0.123_4, "PT"), "0.12");
        assert_eq!(slab_value_text(300.0, "CT", false, "MIP"), "300 HU (MIP)");
        assert_eq!(
            slab_value_text(-500.0, "CT", false, "MinIP"),
            "-500 HU (MinIP)"
        );
        assert_eq!(
            slab_value_text(-2000.0 / 11.0, "CT", true, "moy."),
            "-181.8 HU (moy.)"
        );
        assert_eq!(slab_value_text(-0.01, "CT", true, "moy."), "0.0 HU (moy.)");
        assert_eq!(slab_value_text(12.5, "MR", true, "moy."), "12.5 (moy.)");
    }

    #[test]
    fn input_date_to_da_variants() {
        assert_eq!(input_date_to_da("2024-01-15").as_deref(), Some("20240115"));
        assert_eq!(input_date_to_da(""), None);
        assert_eq!(input_date_to_da("15/01/2024"), None);
    }

    #[test]
    fn csv_field_neutralizes_formulas_and_separators() {
        // Plain text is left as is.
        assert_eq!(csv_field("Longueur"), "Longueur");
        assert_eq!(csv_field("1.2.3"), "1.2.3");
        // A formula lead character is defused with a leading quote.
        assert_eq!(csv_field("=1+1"), "'=1+1");
        assert_eq!(csv_field("-5"), "'-5");
        assert_eq!(csv_field("@SUM(A1)"), "'@SUM(A1)");
        // The separator and quotes force RFC 4180 quoting.
        assert_eq!(csv_field("a;b"), "\"a;b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        // A formula that also holds the separator gets both treatments.
        assert_eq!(
            csv_field("=HYPERLINK(\"x\";\"y\")"),
            "\"'=HYPERLINK(\"\"x\"\";\"\"y\"\")\""
        );
    }
}
