//! Errors returned by the DICOMweb client.

use oxideviewer_core::json::JsonError;
use oxideviewer_core::multipart::MultipartError;
use oxideviewer_core::study::MetaError;

#[derive(Debug, thiserror::Error)]
pub enum DicomWebError {
    #[error("HTTP error: {0}")]
    Http(String),
    #[error("server answered {status}: {body}")]
    Status { status: u16, body: String },
    #[error(transparent)]
    Json(#[from] JsonError),
    #[error(transparent)]
    Meta(#[from] MetaError),
    #[error(transparent)]
    Multipart(#[from] MultipartError),
    #[error("multipart response without boundary")]
    MissingBoundary,
    #[error("response too large: {bytes} bytes")]
    TooLarge { bytes: u64 },
}

impl From<reqwest::Error> for DicomWebError {
    fn from(e: reqwest::Error) -> Self {
        DicomWebError::Http(e.to_string())
    }
}
