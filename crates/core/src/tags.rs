//! Rows of the DICOM tag browser: every attribute of an instance's metadata,
//! sequences flattened with their depth, named from the standard dictionary.

use dicom_core::Tag;
use dicom_core::dictionary::{DataDictionary, DataDictionaryEntry};
use dicom_dictionary_std::StandardDataDictionary;
use serde_json::Value;

use crate::json::{DicomJson, value_to_string};

/// Longest value text shown; longer values are cut with an ellipsis.
const MAX_VALUE_CHARS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRow {
    /// Nesting level: 0 for top-level attributes.
    pub depth: usize,
    /// `(GGGG,EEEE)`, or `Item n` for a sequence item.
    pub tag: String,
    pub vr: String,
    /// Dictionary keyword, empty for private or unknown attributes.
    pub name: String,
    pub value: String,
}

fn parse_key(key: &str) -> Option<Tag> {
    let group = u16::from_str_radix(key.get(0..4)?, 16).ok()?;
    let element = u16::from_str_radix(key.get(4..8)?, 16).ok()?;
    Some(Tag(group, element))
}

fn keyword(tag: Tag) -> String {
    StandardDataDictionary
        .by_tag(tag)
        .map(|e| e.alias().to_owned())
        .unwrap_or_default()
}

fn value_text(attribute: &serde_json::Map<String, Value>) -> String {
    if let Some(Value::String(b64)) = attribute.get("InlineBinary") {
        return format!("<binaire, {} octets>", b64.len() / 4 * 3);
    }
    if attribute.contains_key("BulkDataURI") {
        return "<BulkData>".into();
    }
    let text = attribute
        .get("Value")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(value_to_string)
                .collect::<Vec<_>>()
                .join("\\")
        })
        .unwrap_or_default();
    if text.chars().count() > MAX_VALUE_CHARS {
        let cut: String = text.chars().take(MAX_VALUE_CHARS).collect();
        format!("{cut}…")
    } else {
        text
    }
}

fn push_rows(ds: &DicomJson, depth: usize, rows: &mut Vec<TagRow>) {
    let mut attributes: Vec<_> = ds.attributes().collect();
    attributes.sort_by_key(|(k, _)| k.to_owned());
    for (key, attribute) in attributes {
        let tag = parse_key(key);
        let vr = attribute
            .get("vr")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let items: Vec<DicomJson> = if vr == "SQ" {
            attribute
                .get("Value")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| DicomJson::from_value(v.clone()).ok())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        rows.push(TagRow {
            depth,
            tag: tag.map_or_else(
                || key.to_owned(),
                |t| format!("({:04X},{:04X})", t.group(), t.element()),
            ),
            name: tag.map(keyword).unwrap_or_default(),
            value: if vr == "SQ" {
                format!("{} élément(s)", items.len())
            } else {
                value_text(attribute)
            },
            vr,
        });
        for (i, item) in items.iter().enumerate() {
            rows.push(TagRow {
                depth: depth + 1,
                tag: format!("Item {}", i + 1),
                vr: String::new(),
                name: String::new(),
                value: String::new(),
            });
            push_rows(item, depth + 2, rows);
        }
    }
}

/// Rows of every attribute of `ds`, sequences expanded.
pub fn tag_rows(ds: &DicomJson) -> Vec<TagRow> {
    let mut rows = Vec::new();
    push_rows(ds, 0, &mut rows);
    rows
}

/// Rows whose tag, keyword or value contains `query` (case-insensitive);
/// all rows for an empty query.
pub fn filter_rows<'a>(rows: &'a [TagRow], query: &str) -> Vec<&'a TagRow> {
    let query = query.trim().to_lowercase();
    rows.iter()
        .filter(|r| {
            query.is_empty()
                || r.tag.to_lowercase().contains(&query)
                || r.name.to_lowercase().contains(&query)
                || r.value.to_lowercase().contains(&query)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> DicomJson {
        DicomJson::from_value(json!({
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^Jane"}]},
            "00080060": {"vr": "CS", "Value": ["CT"]},
            "00280030": {"vr": "DS", "Value": [0.5, 0.5]},
            "00091001": {"vr": "LO", "Value": ["privé"]},
            "7FE00010": {"vr": "OW", "BulkDataURI": "http://pacs/bulk"},
            "00282000": {"vr": "OB", "InlineBinary": "AAECAw=="},
            "00081115": {"vr": "SQ", "Value": [
                {"0020000E": {"vr": "UI", "Value": ["1.2.3"]}}
            ]}
        }))
        .unwrap()
    }

    #[test]
    fn rows_are_sorted_named_and_flattened() {
        let rows = tag_rows(&sample());
        let tags: Vec<&str> = rows.iter().map(|r| r.tag.as_str()).collect();
        assert_eq!(
            tags,
            [
                "(0008,0060)",
                "(0008,1115)",
                "Item 1",
                "(0020,000E)",
                "(0009,1001)",
                "(0010,0010)",
                "(0028,0030)",
                "(0028,2000)",
                "(7FE0,0010)"
            ]
        );
        let by_tag = |t: &str| rows.iter().find(|r| r.tag == t).unwrap();
        assert_eq!(by_tag("(0010,0010)").name, "PatientName");
        assert_eq!(by_tag("(0010,0010)").value, "Doe^Jane");
        assert_eq!(by_tag("(0028,0030)").value, "0.5\\0.5");
        assert_eq!(by_tag("(0009,1001)").name, "");
        assert_eq!(by_tag("(0008,1115)").value, "1 élément(s)");
        assert_eq!(by_tag("(0020,000E)").depth, 2);
        assert_eq!(by_tag("(7FE0,0010)").value, "<BulkData>");
        assert_eq!(by_tag("(0028,2000)").value, "<binaire, 6 octets>");
    }

    #[test]
    fn filter_matches_tag_name_or_value() {
        let rows = tag_rows(&sample());
        assert_eq!(filter_rows(&rows, "patientname").len(), 1);
        assert_eq!(filter_rows(&rows, "0028,").len(), 2);
        assert_eq!(filter_rows(&rows, "DOE").len(), 1);
        assert_eq!(filter_rows(&rows, " ").len(), rows.len());
    }
}
