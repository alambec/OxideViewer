//! DICOM JSON model (PS3.18 annex F) with typed accessors.

use base64::Engine;
use dicom_core::value::{C, DataSetSequence, PrimitiveValue};
use dicom_core::{DataElement, Tag, VR};
use dicom_object::InMemDicomObject;
use serde_json::{Map, Value};

/// Errors raised while parsing DICOM JSON payloads.
#[derive(Debug, thiserror::Error)]
pub enum JsonError {
    #[error("invalid JSON: {0}")]
    Syntax(String),
    #[error("expected a JSON object")]
    NotAnObject,
    #[error("expected a JSON array")]
    NotAnArray,
}

/// JSON object key of a tag: eight upper-case hex digits (`GGGGEEEE`).
pub fn tag_key(tag: Tag) -> String {
    format!("{:04X}{:04X}", tag.group(), tag.element())
}

/// One DICOM dataset in the JSON model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DicomJson(Map<String, Value>);

impl DicomJson {
    pub fn from_value(value: Value) -> Result<DicomJson, JsonError> {
        match value {
            Value::Object(map) => Ok(DicomJson(map)),
            _ => Err(JsonError::NotAnObject),
        }
    }

    /// The dataset as JSON text, read back by [`DicomJson::parse`].
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(&self.0).unwrap_or_default()
    }

    /// One dataset from JSON text.
    pub fn parse(text: &str) -> Result<DicomJson, JsonError> {
        let value: Value =
            serde_json::from_str(text).map_err(|e| JsonError::Syntax(e.to_string()))?;
        DicomJson::from_value(value)
    }

    /// Parses a JSON array of datasets, as returned by QIDO-RS and WADO-RS metadata.
    pub fn parse_array(bytes: &[u8]) -> Result<Vec<DicomJson>, JsonError> {
        let value: Value =
            serde_json::from_slice(bytes).map_err(|e| JsonError::Syntax(e.to_string()))?;
        match value {
            Value::Array(items) => items.into_iter().map(DicomJson::from_value).collect(),
            _ => Err(JsonError::NotAnArray),
        }
    }

    fn attribute(&self, tag: Tag) -> Option<&Map<String, Value>> {
        self.0.get(&tag_key(tag))?.as_object()
    }

    fn values(&self, tag: Tag) -> &[Value] {
        self.attribute(tag)
            .and_then(|a| a.get("Value"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn vr(&self, tag: Tag) -> Option<&str> {
        self.attribute(tag)?.get("vr")?.as_str()
    }

    /// First value as a string; person names yield their `Alphabetic` component.
    pub fn str(&self, tag: Tag) -> Option<String> {
        self.values(tag).first().and_then(value_to_string)
    }

    pub fn strings(&self, tag: Tag) -> Vec<String> {
        self.values(tag)
            .iter()
            .filter_map(value_to_string)
            .collect()
    }

    pub fn f64(&self, tag: Tag) -> Option<f64> {
        self.values(tag).first().and_then(value_to_f64)
    }

    pub fn f64s(&self, tag: Tag) -> Vec<f64> {
        self.values(tag).iter().filter_map(value_to_f64).collect()
    }

    pub fn u32(&self, tag: Tag) -> Option<u32> {
        let v = self.f64(tag)?;
        (v >= 0.0 && v <= f64::from(u32::MAX) && v.fract() == 0.0).then_some(v as u32)
    }

    pub fn i32(&self, tag: Tag) -> Option<i32> {
        let v = self.f64(tag)?;
        (v >= f64::from(i32::MIN) && v <= f64::from(i32::MAX) && v.fract() == 0.0)
            .then_some(v as i32)
    }

    pub fn sequence(&self, tag: Tag) -> Vec<DicomJson> {
        self.values(tag)
            .iter()
            .filter_map(|v| DicomJson::from_value(v.clone()).ok())
            .collect()
    }

    /// Items of a sequence, borrowed: unlike `sequence`, nothing is copied,
    /// which matters for sequences of thousands of items (per-frame groups).
    pub fn items(&self, tag: Tag) -> impl Iterator<Item = DicomItem<'_>> {
        items_of(self.values(tag))
    }

    pub fn bulk_data_uri(&self, tag: Tag) -> Option<&str> {
        self.attribute(tag)?.get("BulkDataURI")?.as_str()
    }

    /// Every attribute as `(key, attribute object)`, in tag order.
    pub fn attributes(&self) -> impl Iterator<Item = (&str, &Map<String, Value>)> {
        self.0
            .iter()
            .filter_map(|(k, v)| Some((k.as_str(), v.as_object()?)))
    }

    /// Sets `tag` to one text value of `vr` (replacing what it held, a
    /// `BulkDataURI` or an `InlineBinary` included).
    pub fn set_text(&mut self, tag: Tag, vr: &str, value: &str) {
        self.0.insert(
            tag_key(tag),
            serde_json::json!({"vr": vr, "Value": [value]}),
        );
    }

    pub fn inline_binary(&self, tag: Tag) -> Option<Vec<u8>> {
        let encoded = self.attribute(tag)?.get("InlineBinary")?.as_str()?;
        base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()
    }

    /// The dataset as a dicom-rs object, for the decoders written against
    /// one. Bulk data (`BulkDataURI`) is left out, as are attributes whose key
    /// or VR cannot be read; values that do not fit their VR are dropped.
    pub fn to_object(&self) -> InMemDicomObject {
        object_of(&self.0)
    }
}

fn object_of(map: &Map<String, Value>) -> InMemDicomObject {
    InMemDicomObject::from_element_iter(
        map.iter()
            .filter_map(|(key, attribute)| element_of(key, attribute.as_object()?)),
    )
}

fn tag_of_key(key: &str) -> Option<Tag> {
    if key.len() != 8 {
        return None;
    }
    let tag = u32::from_str_radix(key, 16).ok()?;
    Some(Tag((tag >> 16) as u16, tag as u16))
}

/// Integer values of type `T`: JSON numbers or numeric strings.
fn integers<T: TryFrom<i64>>(values: &[Value]) -> C<T> {
    values
        .iter()
        .filter_map(value_to_f64)
        .filter(|v| v.fract() == 0.0 && v.abs() <= 9.007_199_254_740_992e15)
        .filter_map(|v| T::try_from(v as i64).ok())
        .collect()
}

fn element_of(key: &str, attribute: &Map<String, Value>) -> Option<DataElement<InMemDicomObject>> {
    let tag = tag_of_key(key)?;
    let vr: VR = attribute.get("vr")?.as_str()?.parse().ok()?;
    let values = attribute
        .get("Value")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if vr == VR::SQ {
        let items: Vec<InMemDicomObject> = values
            .iter()
            .filter_map(Value::as_object)
            .map(object_of)
            .collect();
        return Some(DataElement::new(tag, vr, DataSetSequence::from(items)));
    }
    if let Some(encoded) = attribute.get("InlineBinary") {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded.as_str()?)
            .ok()?;
        return Some(DataElement::new(tag, vr, PrimitiveValue::U8(bytes.into())));
    }
    if attribute.contains_key("BulkDataURI") {
        return None;
    }
    if values.is_empty() {
        return Some(DataElement::new(tag, vr, PrimitiveValue::Empty));
    }
    let floats = || values.iter().filter_map(value_to_f64);
    let value = match vr {
        VR::US => PrimitiveValue::U16(integers(values)),
        VR::SS => PrimitiveValue::I16(integers(values)),
        VR::UL => PrimitiveValue::U32(integers(values)),
        VR::SL => PrimitiveValue::I32(integers(values)),
        VR::UV => PrimitiveValue::U64(integers(values)),
        VR::SV => PrimitiveValue::I64(integers(values)),
        VR::FL | VR::OF => PrimitiveValue::F32(floats().map(|v| v as f32).collect()),
        VR::FD | VR::OD => PrimitiveValue::F64(floats().collect()),
        VR::AT => PrimitiveValue::Tags(
            values
                .iter()
                .filter_map(|v| tag_of_key(v.as_str()?))
                .collect(),
        ),
        // Binary VRs carry InlineBinary or BulkDataURI, never Value.
        VR::OB | VR::OW | VR::OL | VR::OV | VR::UN => return None,
        _ => PrimitiveValue::Strs(
            values
                .iter()
                .map(|v| value_to_string(v).unwrap_or_default())
                .collect(),
        ),
    };
    Some(DataElement::new(tag, vr, value))
}

/// A sequence item borrowed from a `DicomJson`, with the accessors needed to
/// walk large functional group sequences.
#[derive(Debug, Clone, Copy)]
pub struct DicomItem<'a>(&'a Map<String, Value>);

impl<'a> DicomItem<'a> {
    fn values(&self, tag: Tag) -> &'a [Value] {
        self.0
            .get(&tag_key(tag))
            .and_then(Value::as_object)
            .and_then(|a| a.get("Value"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn items(&self, tag: Tag) -> impl Iterator<Item = DicomItem<'a>> + use<'a> {
        items_of(self.values(tag))
    }

    pub fn f64(&self, tag: Tag) -> Option<f64> {
        self.values(tag).first().and_then(value_to_f64)
    }

    pub fn f64s(&self, tag: Tag) -> Vec<f64> {
        self.values(tag).iter().filter_map(value_to_f64).collect()
    }

    pub fn u32(&self, tag: Tag) -> Option<u32> {
        let v = self.f64(tag)?;
        (v >= 0.0 && v <= f64::from(u32::MAX) && v.fract() == 0.0).then_some(v as u32)
    }
}

fn items_of(values: &[Value]) -> impl Iterator<Item = DicomItem<'_>> {
    values.iter().filter_map(|v| v.as_object().map(DicomItem))
}

pub(crate) fn value_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Object(pn) => pn.get("Alphabetic")?.as_str().map(str::to_owned),
        _ => None,
    }
}

fn value_to_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The DICOM JSON of `obj`, as a WADO-RS metadata response would give it,
/// without the binary attributes (sent as bulk data).
#[cfg(test)]
pub(crate) fn json_of_object(obj: &InMemDicomObject) -> DicomJson {
    use dicom_core::header::Header;
    use serde_json::json;
    fn map_of(obj: &InMemDicomObject) -> Map<String, Value> {
        let mut map = Map::new();
        for element in obj {
            let vr = element.vr();
            let value: Vec<Value> = match vr {
                VR::SQ => element
                    .items()
                    .unwrap_or(&[])
                    .iter()
                    .map(|item| Value::Object(map_of(item)))
                    .collect(),
                VR::OB | VR::OW | VR::OL | VR::OV | VR::OF | VR::OD | VR::UN => continue,
                VR::AT => match element.value().primitive() {
                    Some(PrimitiveValue::Tags(tags)) => {
                        tags.iter().map(|t| json!(tag_key(*t))).collect()
                    }
                    _ => continue,
                },
                VR::PN => element
                    .to_multi_str()
                    .unwrap()
                    .iter()
                    .map(|n| json!({"Alphabetic": n.trim_end_matches(['\0', ' '])}))
                    .collect(),
                _ => element
                    .to_multi_str()
                    .unwrap()
                    .iter()
                    .map(|v| json!(v.trim_end_matches(['\0', ' '])))
                    .collect(),
            };
            map.insert(
                tag_key(element.tag()),
                json!({"vr": vr.to_string(), "Value": value}),
            );
        }
        map
    }
    DicomJson(map_of(obj))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dicom_dictionary_std::tags;
    use serde_json::json;

    fn ds(v: serde_json::Value) -> DicomJson {
        DicomJson::from_value(v).unwrap()
    }

    #[test]
    fn tag_key_is_upper_hex() {
        assert_eq!(tag_key(tags::STUDY_INSTANCE_UID), "0020000D");
    }

    #[test]
    fn str_reads_first_string_value() {
        let d = ds(json!({"0020000D": {"vr": "UI", "Value": ["1.2.3"]}}));
        assert_eq!(d.str(tags::STUDY_INSTANCE_UID).as_deref(), Some("1.2.3"));
        assert_eq!(d.vr(tags::STUDY_INSTANCE_UID), Some("UI"));
    }

    #[test]
    fn str_reads_person_name_alphabetic() {
        let d = ds(json!({"00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^John"}]}}));
        assert_eq!(d.str(tags::PATIENT_NAME).as_deref(), Some("Doe^John"));
    }

    #[test]
    fn f64_accepts_numbers_and_numeric_strings() {
        let d = ds(json!({
            "00281053": {"vr": "DS", "Value": ["1.5"]},
            "00180050": {"vr": "FD", "Value": [2.25]},
            "00200013": {"vr": "IS", "Value": [" 7 "]},
            "00280010": {"vr": "US", "Value": [512]}
        }));
        assert_eq!(d.f64(tags::RESCALE_SLOPE), Some(1.5));
        assert_eq!(d.f64(tags::SLICE_THICKNESS), Some(2.25));
        assert_eq!(d.i32(tags::INSTANCE_NUMBER), Some(7));
        assert_eq!(d.u32(tags::ROWS), Some(512));
    }

    #[test]
    fn f64s_reads_multi_valued() {
        let d = ds(json!({"00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]}}));
        assert_eq!(
            d.f64s(tags::IMAGE_ORIENTATION_PATIENT),
            vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
        );
    }

    #[test]
    fn missing_or_empty_attribute_is_none() {
        let d = ds(json!({
            "00081030": {"vr": "LO"},
            "0008103E": {"vr": "LO", "Value": []}
        }));
        assert_eq!(d.str(tags::PATIENT_ID), None);
        assert_eq!(d.str(tags::STUDY_DESCRIPTION), None);
        assert_eq!(d.str(tags::SERIES_DESCRIPTION), None);
        assert!(d.strings(tags::SERIES_DESCRIPTION).is_empty());
        assert!(d.f64s(tags::IMAGE_ORIENTATION_PATIENT).is_empty());
    }

    #[test]
    fn sequence_returns_items() {
        let d = ds(json!({"00081199": {"vr": "SQ", "Value": [
            {"00081155": {"vr": "UI", "Value": ["1.1"]}},
            {"00081155": {"vr": "UI", "Value": ["1.2"]}}
        ]}}));
        let items = d.sequence(tags::REFERENCED_SOP_SEQUENCE);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[1].str(tags::REFERENCED_SOP_INSTANCE_UID).as_deref(),
            Some("1.2")
        );
    }

    #[test]
    fn inline_binary_decodes_base64() {
        let d = ds(json!({"7FE00010": {"vr": "OW", "InlineBinary": "AQID"}}));
        assert_eq!(d.inline_binary(tags::PIXEL_DATA), Some(vec![1, 2, 3]));
    }

    #[test]
    fn bulk_data_uri_is_exposed() {
        let d = ds(json!({"7FE00010": {"vr": "OW", "BulkDataURI": "http://x/bulk"}}));
        assert_eq!(d.bulk_data_uri(tags::PIXEL_DATA), Some("http://x/bulk"));
    }

    #[test]
    fn parse_array_rejects_object() {
        assert!(matches!(
            DicomJson::parse_array(b"{}"),
            Err(JsonError::NotAnArray)
        ));
        assert!(matches!(
            DicomJson::parse_array(b"[1"),
            Err(JsonError::Syntax(_))
        ));
        assert_eq!(DicomJson::parse_array(b"[{}]").unwrap().len(), 1);
    }

    #[test]
    fn to_object_converts_every_kind_of_value() {
        let d = ds(json!({
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.66.4"]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^John"}]},
            "00200032": {"vr": "DS", "Value": [-2.5, "3", 1e-5]},
            "00200013": {"vr": "IS", "Value": [7]},
            "00280010": {"vr": "US", "Value": [512]},
            "00281052": {"vr": "SS", "Value": [-1024]},
            "00189327": {"vr": "FD", "Value": [1.25]},
            "00209165": {"vr": "AT", "Value": ["0062000B"]},
            "00081030": {"vr": "LO"},
            "00020001": {"vr": "OB", "BulkDataURI": "http://pacs/bulk/1"},
            "7FE00010": {"vr": "OW", "InlineBinary": "AQID"},
            "zzzz0000": {"vr": "LO", "Value": ["x"]},
            "00620002": {"vr": "SQ", "Value": [
                {"0062001E": {"vr": "CS", "Value": ["AUTOMATIC"]},
                 "00620004": {"vr": "US", "Value": [3]}}
            ]}
        }));
        let obj = d.to_object();
        let text = |tag| obj.element(tag).unwrap().to_str().unwrap().to_string();
        assert_eq!(text(tags::SOP_CLASS_UID), "1.2.840.10008.5.1.4.1.1.66.4");
        assert_eq!(text(tags::PATIENT_NAME), "Doe^John");
        assert_eq!(
            obj.element(tags::IMAGE_POSITION_PATIENT)
                .unwrap()
                .to_multi_float64()
                .unwrap(),
            vec![-2.5, 3.0, 1e-5]
        );
        assert_eq!(
            obj.element(tags::INSTANCE_NUMBER)
                .unwrap()
                .to_int::<i32>()
                .unwrap(),
            7
        );
        assert_eq!(obj.element(tags::ROWS).unwrap().vr(), VR::US);
        assert_eq!(
            obj.element(tags::ROWS).unwrap().to_int::<u32>().unwrap(),
            512
        );
        assert_eq!(
            obj.element(tags::RESCALE_INTERCEPT)
                .unwrap()
                .to_int::<i32>()
                .unwrap(),
            -1024
        );
        assert_eq!(
            obj.element(tags::DIMENSION_INDEX_POINTER)
                .unwrap()
                .value()
                .primitive(),
            Some(&PrimitiveValue::Tags(
                [tags::REFERENCED_SEGMENT_NUMBER].into_iter().collect()
            ))
        );
        assert_eq!(
            obj.element(tags::STUDY_DESCRIPTION)
                .unwrap()
                .value()
                .primitive(),
            Some(&PrimitiveValue::Empty)
        );
        assert!(obj.element(tags::FILE_META_INFORMATION_VERSION).is_err());
        assert_eq!(
            obj.element(tags::PIXEL_DATA)
                .unwrap()
                .to_bytes()
                .unwrap()
                .as_ref(),
            &[1, 2, 3]
        );
        let segment = &obj
            .element(tags::SEGMENT_SEQUENCE)
            .unwrap()
            .items()
            .unwrap()[0];
        assert_eq!(
            segment
                .element(tags::SEGMENT_NUMBER)
                .unwrap()
                .to_int::<u16>()
                .unwrap(),
            3
        );
    }

    #[test]
    fn json_of_object_round_trips_through_to_object() {
        let d = ds(json!({
            "00080016": {"vr": "UI", "Value": ["1.2.3"]},
            "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^John"}]},
            "00280010": {"vr": "US", "Value": [512]},
            "00209165": {"vr": "AT", "Value": ["0062000B"]},
            "00620002": {"vr": "SQ", "Value": [{"00620004": {"vr": "US", "Value": [3]}}]}
        }));
        let back = json_of_object(&d.to_object());
        assert_eq!(back.str(tags::SOP_CLASS_UID).as_deref(), Some("1.2.3"));
        assert_eq!(back.str(tags::PATIENT_NAME).as_deref(), Some("Doe^John"));
        assert_eq!(back.u32(tags::ROWS), Some(512));
        assert_eq!(
            back.str(tags::DIMENSION_INDEX_POINTER).as_deref(),
            Some("0062000B")
        );
        assert_eq!(
            back.sequence(tags::SEGMENT_SEQUENCE)[0].u32(tags::SEGMENT_NUMBER),
            Some(3)
        );
    }
}
