//! STOW-RS response parsing.

use dicom_dictionary_std::tags;
use oxideviewer_core::json::{DicomJson, JsonError};

use crate::DicomWebError;

/// Outcome of a STOW-RS request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoreResponse {
    pub referenced_sop_uids: Vec<String>,
    /// SOP Instance UID and Failure Reason of each rejected instance.
    pub failed: Vec<(String, u16)>,
}

impl StoreResponse {
    pub fn from_json(ds: &DicomJson) -> StoreResponse {
        let uid = |item: &DicomJson| {
            item.str(tags::REFERENCED_SOP_INSTANCE_UID)
                .unwrap_or_default()
        };
        StoreResponse {
            referenced_sop_uids: ds
                .sequence(tags::REFERENCED_SOP_SEQUENCE)
                .iter()
                .map(uid)
                .collect(),
            failed: ds
                .sequence(tags::FAILED_SOP_SEQUENCE)
                .iter()
                .map(|item| {
                    let reason = item.u32(tags::FAILURE_REASON).unwrap_or(0);
                    (uid(item), u16::try_from(reason).unwrap_or(u16::MAX))
                })
                .collect(),
        }
    }
}

/// Interprets a STOW-RS HTTP response. 2xx and 409 carry a store report; a 409
/// that lists no failed instance is not a usable report and becomes `Status`.
pub(crate) fn interpret_store_response(
    status: u16,
    body: &[u8],
) -> Result<StoreResponse, DicomWebError> {
    let status_error = || DicomWebError::Status {
        status,
        body: String::from_utf8_lossy(body).into_owned(),
    };
    if !((200..300).contains(&status) || status == 409) {
        return Err(status_error());
    }
    let response = if body.iter().all(u8::is_ascii_whitespace) {
        StoreResponse::default()
    } else {
        let value = serde_json::from_slice(body).map_err(|e| JsonError::Syntax(e.to_string()))?;
        StoreResponse::from_json(&DicomJson::from_value(value)?)
    };
    if status == 409 && response.failed.is_empty() {
        return Err(status_error());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxideviewer_core::json::DicomJson;
    use serde_json::json;

    #[test]
    fn store_response_parses_referenced_and_failed() {
        let ds = DicomJson::from_value(json!({
            "00081199": {"vr": "SQ", "Value": [
                {"00081155": {"vr": "UI", "Value": ["1.1"]}},
                {"00081155": {"vr": "UI", "Value": ["1.2"]}}
            ]},
            "00081198": {"vr": "SQ", "Value": [
                {"00081155": {"vr": "UI", "Value": ["1.3"]}, "00081197": {"vr": "US", "Value": [272]}}
            ]}
        }))
        .unwrap();
        let r = StoreResponse::from_json(&ds);
        assert_eq!(r.referenced_sop_uids, vec!["1.1", "1.2"]);
        assert_eq!(r.failed, vec![("1.3".to_string(), 272)]);
    }

    #[test]
    fn conflict_without_failures_is_an_error() {
        let err = interpret_store_response(409, b"").unwrap_err();
        assert!(matches!(err, DicomWebError::Status { status: 409, .. }));
        let body = br#"{"00081198":{"vr":"SQ","Value":[{"00081155":{"vr":"UI","Value":["1.3"]},"00081197":{"vr":"US","Value":[272]}}]}}"#;
        let ok = interpret_store_response(409, body).unwrap();
        assert_eq!(ok.failed, vec![("1.3".to_string(), 272)]);
    }

    #[test]
    fn success_with_empty_body_is_empty_response() {
        assert_eq!(
            interpret_store_response(200, b" ").unwrap(),
            StoreResponse::default()
        );
        assert!(matches!(
            interpret_store_response(500, b"boom"),
            Err(DicomWebError::Status { status: 500, .. })
        ));
    }

    #[test]
    fn empty_store_response() {
        let r = StoreResponse::from_json(&DicomJson::default());
        assert!(r.referenced_sop_uids.is_empty() && r.failed.is_empty());
    }
}
