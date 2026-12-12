//! Async DICOMweb (QIDO-RS, WADO-RS, STOW-RS) client for native and wasm targets.

mod error;
mod query;
mod store;

pub use error::DicomWebError;
pub use query::StudyQuery;
pub use store::StoreResponse;

use dicom_dictionary_std::tags;
use oxideviewer_core::json::DicomJson;
use oxideviewer_core::multipart::{self, Part};
use oxideviewer_core::study::{
    InstanceMeta, InstanceSummary, MetaError, SeriesSummary, StudySummary, sort_instances,
};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Method, RequestBuilder, Response, StatusCode, Url};

const DICOM_JSON: &str = "application/dicom+json";
const ACCEPT_NATIVE_FRAMES: &str =
    "multipart/related; type=\"application/octet-stream\"; transfer-syntax=1.2.840.10008.1.2.1";
const ACCEPT_ANY_FRAMES: &str =
    "multipart/related; type=\"application/octet-stream\"; transfer-syntax=*";
const ACCEPT_BULK_DATA: &str =
    "multipart/related; type=\"application/octet-stream\", application/octet-stream";
const ACCEPT_PART10: &str = "multipart/related; type=\"application/dicom\"; transfer-syntax=*";

/// Largest response body read into memory. A body is read chunk by chunk
/// and refused as soon as it passes this, so a hostile server cannot drive
/// the tab out of memory with a multi-gigabyte response, whatever its
/// `Content-Length` says (absent, false, or the compressed size of a
/// gzip-encoded body, which the browser inflates before handing it over).
/// A declared length above it is refused before anything is read.
const MAX_RESPONSE_BYTES: u64 = 1 << 30;

/// Largest error body kept (for the message): the rest is not read.
const MAX_ERROR_BODY_BYTES: usize = 64 << 10;

/// Room reserved up front from a declared `Content-Length`, at most: a
/// server cannot make the client allocate a gigabyte by announcing one.
const MAX_PREALLOCATION: u64 = 64 << 20;

/// Whether a declared `Content-Length` is over `max` (absent length: no).
fn over_limit(content_length: Option<u64>, max: u64) -> bool {
    content_length.is_some_and(|n| n > max)
}

/// Reads a whole body, at most [`MAX_RESPONSE_BYTES`].
async fn read_body(response: Response) -> Result<Vec<u8>, DicomWebError> {
    let declared = response.content_length();
    if over_limit(declared, MAX_RESPONSE_BYTES) {
        return Err(DicomWebError::TooLarge {
            bytes: declared.unwrap_or(0),
        });
    }
    collect_capped(response.bytes_stream(), declared, MAX_RESPONSE_BYTES).await
}

/// Reads a whole body, at most `max` bytes (refused as soon as it passes
/// them, or before anything is read when its declared length does),
/// telling `progress` the bytes received so far and the declared length.
async fn read_body_with_progress(
    response: Response,
    max: u64,
    progress: Progress<'_>,
) -> Result<Vec<u8>, DicomWebError> {
    let declared = response.content_length();
    if over_limit(declared, max) {
        return Err(DicomWebError::TooLarge {
            bytes: declared.unwrap_or(0),
        });
    }
    collect_with_progress(response.bytes_stream(), declared, max, progress).await
}

/// What a long download tells as it goes: the bytes received so far and
/// the length the server announced (`Content-Length`), if any.
pub type Progress<'a> = &'a mut dyn FnMut(u64, Option<u64>);

/// Concatenates the chunks of `stream`, failing with `TooLarge` as soon as
/// they pass `max` bytes (the rest is never read). `declared` (a length the
/// server announced) only sizes the first allocation.
async fn collect_capped<S, B, E>(
    stream: S,
    declared: Option<u64>,
    max: u64,
) -> Result<Vec<u8>, DicomWebError>
where
    S: futures::Stream<Item = Result<B, E>>,
    B: AsRef<[u8]>,
    E: Into<DicomWebError>,
{
    collect_with_progress(stream, declared, max, &mut |_, _| {}).await
}

/// [`collect_capped`], telling `progress` the bytes received after each
/// chunk.
async fn collect_with_progress<S, B, E>(
    stream: S,
    declared: Option<u64>,
    max: u64,
    progress: Progress<'_>,
) -> Result<Vec<u8>, DicomWebError>
where
    S: futures::Stream<Item = Result<B, E>>,
    B: AsRef<[u8]>,
    E: Into<DicomWebError>,
{
    use futures::StreamExt;
    let reserve = declared.unwrap_or(0).min(max).min(MAX_PREALLOCATION);
    let mut body = Vec::with_capacity(reserve as usize);
    let mut stream = std::pin::pin!(stream);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(Into::into)?;
        let chunk = chunk.as_ref();
        let total = body.len() as u64 + chunk.len() as u64;
        if total > max {
            return Err(DicomWebError::TooLarge { bytes: total });
        }
        body.extend_from_slice(chunk);
        progress(total, declared);
    }
    Ok(body)
}

/// The first `max` bytes of `stream` (or all of it if shorter); a read
/// error ends it. Stops reading once `max` bytes are in.
async fn collect_prefix<S, B, E>(stream: S, max: usize) -> Vec<u8>
where
    S: futures::Stream<Item = Result<B, E>>,
    B: AsRef<[u8]>,
{
    use futures::StreamExt;
    let mut body = Vec::new();
    let mut stream = std::pin::pin!(stream);
    while body.len() < max {
        let Some(Ok(chunk)) = stream.next().await else {
            break;
        };
        let chunk = chunk.as_ref();
        body.extend_from_slice(&chunk[..chunk.len().min(max - body.len())]);
    }
    body
}

/// A frame as sent by the server.
#[derive(Debug, Clone, PartialEq)]
pub struct EncodedFrame {
    /// The `transfer-syntax` parameter of the part's own `Content-Type`
    /// (not the envelope's, which may say `*`); `None` without one or with
    /// `*`: the caller decides (`core::image::codec::frame_syntax`).
    pub transfer_syntax: Option<String>,
    pub data: Vec<u8>,
}

/// Where an instance of a study is: its series and its own UID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceLocation {
    pub series_uid: String,
    pub sop_uid: String,
}

/// Service roots of a DICOMweb server, without trailing slash.
#[derive(Debug, Clone, PartialEq)]
pub struct DicomWebConfig {
    pub qido_root: String,
    pub wado_root: String,
    pub stow_root: String,
    /// Full `Authorization` header value, e.g. `Bearer <token>`.
    pub auth_header: Option<String>,
    /// URLs the `Authorization` header may be sent to (see `url_within`),
    /// e.g. the `aud` of a launch JWT; empty: every request carries it.
    pub auth_scope: Vec<String>,
}

impl DicomWebConfig {
    /// Same root for QIDO, WADO and STOW, as with Orthanc or dcm4chee.
    pub fn single_root(root: &str) -> DicomWebConfig {
        let root = root.trim_end_matches('/').to_owned();
        DicomWebConfig {
            qido_root: root.clone(),
            wado_root: root.clone(),
            stow_root: root,
            auth_header: None,
            auth_scope: Vec::new(),
        }
    }
}

/// Whether `url` is `base` or below it: same scheme, host and port, and a
/// path equal to the path of `base` or under it on a segment boundary
/// (`/dicomweb` covers `/dicomweb/x`, not `/dicomweb-x`). Both must be
/// absolute; `..` segments are resolved first.
pub fn url_within(url: &str, base: &str) -> bool {
    let (Ok(url), Ok(base)) = (Url::parse(url), Url::parse(base)) else {
        return false;
    };
    if url.origin() != base.origin() || !url.origin().is_tuple() {
        return false;
    }
    let prefix = base.path().trim_end_matches('/');
    match url.path().strip_prefix(prefix) {
        Some(rest) => rest.is_empty() || rest.starts_with('/'),
        None => false,
    }
}

/// DICOMweb client; cheap to clone. Clones share the authorization header
/// set by `set_auth_header` (e.g. a refreshed OIDC access token).
#[derive(Debug, Clone)]
pub struct DicomWebClient {
    http: reqwest::Client,
    config: DicomWebConfig,
    auth: std::sync::Arc<std::sync::RwLock<Option<String>>>,
}

impl DicomWebClient {
    pub fn new(config: DicomWebConfig) -> DicomWebClient {
        DicomWebClient::with_http(config, reqwest::Client::new())
    }

    /// A client sending its requests through `http`, e.g. a `reqwest::Client`
    /// built with default headers (a launch token's `Authorization`).
    pub fn with_http(config: DicomWebConfig, http: reqwest::Client) -> DicomWebClient {
        DicomWebClient {
            http,
            auth: std::sync::Arc::new(std::sync::RwLock::new(config.auth_header.clone())),
            config,
        }
    }

    /// Replaces the `Authorization` header of this client and its clones.
    pub fn set_auth_header(&self, header: Option<String>) {
        if let Ok(mut auth) = self.auth.write() {
            *auth = header;
        }
    }

    /// Current `Authorization` header value.
    pub fn auth_header(&self) -> Option<String> {
        self.auth.read().ok().and_then(|a| a.clone())
    }

    pub fn config(&self) -> &DicomWebConfig {
        &self.config
    }

    pub async fn search_studies(&self, q: &StudyQuery) -> Result<Vec<StudySummary>, DicomWebError> {
        let mut url = self.url(&self.config.qido_root, "studies")?;
        url.query_pairs_mut().extend_pairs(q.to_query_pairs());
        let items = self.get_json_array(url).await?;
        Ok(items
            .iter()
            .map(StudySummary::from_json)
            .collect::<Result<_, _>>()?)
    }

    pub async fn search_series(
        &self,
        study_uid: &str,
    ) -> Result<Vec<SeriesSummary>, DicomWebError> {
        let mut url = self.url(
            &self.config.qido_root,
            &format!("studies/{study_uid}/series"),
        )?;
        url.query_pairs_mut()
            .append_pair("includefield", "0008103E,00201209,00200011");
        let items = self.get_json_array(url).await?;
        Ok(items
            .iter()
            .map(|ds| SeriesSummary::from_json_in_study(ds, study_uid))
            .collect::<Result<_, _>>()?)
    }

    /// Instances of a series (QIDO-RS), with the extra attributes
    /// `includefield` names (hexadecimal tags, comma separated): a light
    /// listing, unlike the series metadata which holds every attribute (all
    /// the contour data of a structure set).
    pub async fn search_instances(
        &self,
        study_uid: &str,
        series_uid: &str,
        includefield: &str,
    ) -> Result<Vec<InstanceSummary>, DicomWebError> {
        let mut url = self.url(
            &self.config.qido_root,
            &format!("studies/{study_uid}/series/{series_uid}/instances"),
        )?;
        if !includefield.is_empty() {
            url.query_pairs_mut()
                .append_pair("includefield", includefield);
        }
        let items = self.get_json_array(url).await?;
        Ok(items
            .iter()
            .map(InstanceSummary::from_json)
            .collect::<Result<_, _>>()?)
    }

    /// The first instance a QIDO-RS search of series `series_uid` lists
    /// (`limit=1`; a server ignoring the limit lists the series, its first
    /// row kept): BF-06 reads the patient of a study from its WADO metadata.
    pub async fn first_instance(
        &self,
        study_uid: &str,
        series_uid: &str,
    ) -> Result<Option<InstanceSummary>, DicomWebError> {
        self.first_instance_with(study_uid, series_uid, "").await
    }

    /// As [`DicomWebClient::first_instance`], with the extra attributes `includefield` names
    /// (hexadecimal tags, comma separated): what a series refers to, its frame of reference.
    pub async fn first_instance_with(
        &self,
        study_uid: &str,
        series_uid: &str,
        includefield: &str,
    ) -> Result<Option<InstanceSummary>, DicomWebError> {
        let mut url = self.url(
            &self.config.qido_root,
            &format!("studies/{study_uid}/series/{series_uid}/instances"),
        )?;
        url.query_pairs_mut().append_pair("limit", "1");
        if !includefield.is_empty() {
            url.query_pairs_mut()
                .append_pair("includefield", includefield);
        }
        let items = self.get_json_array(url).await?;
        items
            .first()
            .map(InstanceSummary::from_json)
            .transpose()
            .map_err(Into::into)
    }

    /// The series of instance `sop_uid` in a study (QIDO-RS at study level),
    /// e.g. the plan an RT Dose references; `None` when the study has no
    /// such instance.
    pub async fn find_instance(
        &self,
        study_uid: &str,
        sop_uid: &str,
    ) -> Result<Option<InstanceLocation>, DicomWebError> {
        let mut url = self.url(
            &self.config.qido_root,
            &format!("studies/{study_uid}/instances"),
        )?;
        url.query_pairs_mut()
            .append_pair("SOPInstanceUID", sop_uid)
            .append_pair("includefield", "0020000E");
        let items = self.get_json_array(url).await?;
        // A server that ignores the filter lists the whole study.
        let Some(found) = items
            .iter()
            .find(|ds| ds.str(tags::SOP_INSTANCE_UID).as_deref() == Some(sop_uid))
        else {
            return Ok(None);
        };
        let series_uid = found
            .str(tags::SERIES_INSTANCE_UID)
            .filter(|s| !s.is_empty())
            .ok_or(MetaError::MissingUid("SeriesInstanceUID"))?;
        Ok(Some(InstanceLocation {
            series_uid,
            sop_uid: sop_uid.to_owned(),
        }))
    }

    /// Instance metadata of a series, sorted for stack display.
    pub async fn series_metadata(
        &self,
        study_uid: &str,
        series_uid: &str,
    ) -> Result<Vec<InstanceMeta>, DicomWebError> {
        let path = format!("studies/{study_uid}/series/{series_uid}/metadata");
        let items = self
            .get_json_array(self.url(&self.config.wado_root, &path)?)
            .await?;
        let mut instances = items
            .iter()
            .map(InstanceMeta::from_json)
            .collect::<Result<Vec<_>, _>>()?;
        sort_instances(&mut instances);
        Ok(instances)
    }

    /// Metadata of one instance (`…/instances/{uid}/metadata`): for servers
    /// whose series metadata leaves out large sequences (e.g. the per-frame
    /// tile positions of a slide).
    pub async fn instance_metadata(
        &self,
        study_uid: &str,
        series_uid: &str,
        sop_instance_uid: &str,
    ) -> Result<InstanceMeta, DicomWebError> {
        let path = format!(
            "studies/{study_uid}/series/{series_uid}/instances/{sop_instance_uid}/metadata"
        );
        let items = self
            .get_json_array(self.url(&self.config.wado_root, &path)?)
            .await?;
        let first = items.first().ok_or_else(|| DicomWebError::Status {
            status: 404,
            body: format!("no metadata for instance {sop_instance_uid}"),
        })?;
        Ok(InstanceMeta::from_json(first)?)
    }

    /// Metadata of one instance as DICOM JSON, every attribute kept: for
    /// decoders that need more than `InstanceMeta` (e.g. a SEG whose Part 10
    /// file the server refuses).
    pub async fn instance_metadata_json(
        &self,
        study_uid: &str,
        series_uid: &str,
        sop_instance_uid: &str,
    ) -> Result<DicomJson, DicomWebError> {
        let path = format!(
            "studies/{study_uid}/series/{series_uid}/instances/{sop_instance_uid}/metadata"
        );
        self.get_json_array(self.url(&self.config.wado_root, &path)?)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| DicomWebError::Status {
                status: 404,
                body: format!("no metadata for instance {sop_instance_uid}"),
            })
    }

    /// Native (Explicit VR Little Endian) pixel data of the given 1-based frames, in order.
    pub async fn retrieve_frames(
        &self,
        study_uid: &str,
        series_uid: &str,
        sop_uid: &str,
        frames: &[u32],
    ) -> Result<Vec<Vec<u8>>, DicomWebError> {
        let list = frames
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let path =
            format!("studies/{study_uid}/series/{series_uid}/instances/{sop_uid}/frames/{list}");
        let parts = self
            .get_multipart(
                self.url(&self.config.wado_root, &path)?,
                ACCEPT_NATIVE_FRAMES,
            )
            .await?;
        Ok(parts.into_iter().map(|p| p.body).collect())
    }

    /// The given 1-based frames, in order, in the transfer syntax the server
    /// stores them (`stored = true`) or transcoded to Explicit VR Little
    /// Endian, each with its transfer syntax.
    pub async fn retrieve_encoded_frames(
        &self,
        study_uid: &str,
        series_uid: &str,
        sop_uid: &str,
        frames: &[u32],
        stored: bool,
    ) -> Result<Vec<EncodedFrame>, DicomWebError> {
        let list = frames
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let path =
            format!("studies/{study_uid}/series/{series_uid}/instances/{sop_uid}/frames/{list}");
        let accept = if stored {
            ACCEPT_ANY_FRAMES
        } else {
            ACCEPT_NATIVE_FRAMES
        };
        let parts = self
            .get_multipart(self.url(&self.config.wado_root, &path)?, accept)
            .await?;
        Ok(parts
            .into_iter()
            .map(|p| EncodedFrame {
                transfer_syntax: p
                    .header("Content-Type")
                    .and_then(multipart::transfer_syntax_param)
                    .filter(|ts| ts != "*"),
                data: p.body,
            })
            .collect())
    }

    /// The bytes behind a `BulkDataURI` of the metadata (a palette's table,
    /// …): the first part of a multipart answer, or the raw body. The URI
    /// is resolved by `bulk_url`.
    pub async fn retrieve_bulk_data(&self, uri: &str) -> Result<Vec<u8>, DicomWebError> {
        let url = self.bulk_url(uri)?;
        let response = self.get(url, ACCEPT_BULK_DATA).await?;
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let bytes = read_body(response).await?;
        if !content_type
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("multipart/")
        {
            return Ok(bytes);
        }
        let boundary = multipart::boundary_from_content_type(&content_type)
            .or_else(|| multipart::boundary_from_body(&bytes))
            .ok_or(DicomWebError::MissingBoundary)?;
        multipart::parse_multipart(&bytes, &boundary)?
            .into_iter()
            .next()
            .map(|p| p.body)
            .ok_or(DicomWebError::Multipart(
                multipart::MultipartError::MalformedPart,
            ))
    }

    /// Every part behind a `BulkDataURI`, in order, empty ones included (the
    /// raw body as one part when the answer is not multipart): the Pixel
    /// Data of an encapsulated video, which Orthanc sends as its Basic
    /// Offset Table then one part per fragment
    /// (`core::video::join_bulk_parts` puts them together). At most `max`
    /// bytes are received, refused as soon as they pass it; `progress`
    /// follows the download.
    pub async fn retrieve_bulk_parts(
        &self,
        uri: &str,
        max: u64,
        progress: Progress<'_>,
    ) -> Result<Vec<Vec<u8>>, DicomWebError> {
        let url = self.bulk_url(uri)?;
        let response = self.get(url, ACCEPT_BULK_DATA).await?;
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        let bytes = read_body_with_progress(response, max, progress).await?;
        if !content_type
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("multipart/")
        {
            return Ok(vec![bytes]);
        }
        let boundary = multipart::boundary_from_content_type(&content_type)
            .or_else(|| multipart::boundary_from_body(&bytes))
            .ok_or(DicomWebError::MissingBoundary)?;
        Ok(multipart::parse_multipart(&bytes, &boundary)?
            .into_iter()
            .map(|p| p.body)
            .collect())
    }

    /// [`DicomWebClient::retrieve_instance`] of at most `max` bytes (a
    /// video), `progress` following the download.
    pub async fn retrieve_instance_capped(
        &self,
        study_uid: &str,
        series_uid: &str,
        sop_uid: &str,
        max: u64,
        progress: Progress<'_>,
    ) -> Result<Vec<u8>, DicomWebError> {
        let path = format!("studies/{study_uid}/series/{series_uid}/instances/{sop_uid}");
        let response = self
            .get(self.url(&self.config.wado_root, &path)?, ACCEPT_PART10)
            .await?;
        let declared = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(multipart::boundary_from_content_type);
        // The envelope adds its headers and boundaries to the file.
        let envelope = 64 << 10;
        let bytes = read_body_with_progress(response, max + envelope, progress).await?;
        let boundary = declared
            .or_else(|| multipart::boundary_from_body(&bytes))
            .ok_or(DicomWebError::MissingBoundary)?;
        let file = multipart::parse_multipart(&bytes, &boundary)?
            .into_iter()
            .next()
            .map(|p| p.body)
            .ok_or(DicomWebError::Multipart(
                multipart::MultipartError::MalformedPart,
            ))?;
        if file.len() as u64 > max {
            return Err(DicomWebError::TooLarge {
                bytes: file.len() as u64,
            });
        }
        Ok(file)
    }

    /// Where to fetch a `BulkDataURI`: a relative one under the WADO root;
    /// an absolute one as given when it is under the WADO root, else its
    /// path from `studies/` on rebased on the WADO root — servers write
    /// their own address (Orthanc: `http://localhost:8042/dicom-web/…`),
    /// which the browser cannot reach behind the viewer's proxy, and the
    /// request then stays on the configured server.
    pub fn bulk_url(&self, uri: &str) -> Result<Url, DicomWebError> {
        let root = &self.config.wado_root;
        let invalid =
            |e: <Url as std::str::FromStr>::Err| DicomWebError::Http(format!("invalid URL: {e}"));
        let base = Url::parse(&format!("{}/", root.trim_end_matches('/'))).map_err(invalid)?;
        let Ok(absolute) = Url::parse(uri) else {
            return base.join(uri.trim_start_matches('/')).map_err(invalid);
        };
        if url_within(absolute.as_str(), root) {
            return Ok(absolute);
        }
        let path = absolute.path();
        match path.find("/studies/") {
            Some(at) => {
                let mut rebased = base.join(&path[at + 1..]).map_err(invalid)?;
                rebased.set_query(absolute.query());
                Ok(rebased)
            }
            None => Ok(absolute),
        }
    }

    /// The instance as a DICOM Part 10 file, in whatever transfer syntax the server stores.
    pub async fn retrieve_instance(
        &self,
        study_uid: &str,
        series_uid: &str,
        sop_uid: &str,
    ) -> Result<Vec<u8>, DicomWebError> {
        let path = format!("studies/{study_uid}/series/{series_uid}/instances/{sop_uid}");
        let parts = self
            .get_multipart(self.url(&self.config.wado_root, &path)?, ACCEPT_PART10)
            .await?;
        parts
            .into_iter()
            .next()
            .map(|p| p.body)
            .ok_or(DicomWebError::Multipart(
                multipart::MultipartError::MalformedPart,
            ))
    }

    /// Stores Part 10 instances. A 409 (all instances rejected) is returned as `Ok`
    /// with every instance listed in `failed`.
    pub async fn store_instances(
        &self,
        study_uid: Option<&str>,
        instances: &[Vec<u8>],
    ) -> Result<StoreResponse, DicomWebError> {
        let path = match study_uid {
            Some(uid) => format!("studies/{uid}"),
            None => "studies".to_owned(),
        };
        let boundary = multipart::new_boundary();
        let parts: Vec<Part> = instances
            .iter()
            .map(|bytes| Part {
                headers: vec![("Content-Type".into(), "application/dicom".into())],
                body: bytes.clone(),
            })
            .collect();
        let response = self
            .request(Method::POST, self.url(&self.config.stow_root, &path)?)
            .header(ACCEPT, DICOM_JSON)
            .header(
                CONTENT_TYPE,
                format!("multipart/related; type=\"application/dicom\"; boundary={boundary}"),
            )
            .body(multipart::build_multipart(&parts, &boundary))
            .send()
            .await?;
        let status = response.status().as_u16();
        let body = read_body(response).await?;
        store::interpret_store_response(status, &body)
    }

    /// `root` with `path` appended one segment at a time. Each `/`-separated
    /// segment is percent-encoded, so a UID carrying `?`, `#` or `/` (from a
    /// crafted `?StudyInstanceUIDs=` or a hostile server) cannot inject a
    /// query or reach another path; `.`/`..` segments are dropped, so the
    /// request can never climb above the DICOMweb root.
    fn url(&self, root: &str, path: &str) -> Result<Url, DicomWebError> {
        let mut url =
            Url::parse(root).map_err(|e| DicomWebError::Http(format!("invalid URL: {e}")))?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|()| DicomWebError::Http(format!("invalid URL root: {root}")))?;
            for segment in path
                .split('/')
                .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            {
                segments.push(segment);
            }
        }
        Ok(url)
    }

    fn request(&self, method: Method, url: Url) -> RequestBuilder {
        let scope = &self.config.auth_scope;
        let authorized =
            scope.is_empty() || scope.iter().any(|base| url_within(url.as_str(), base));
        let builder = self.http.request(method, url);
        match self.auth_header().filter(|_| authorized) {
            Some(auth) => builder.header(AUTHORIZATION, auth),
            None => builder,
        }
    }

    async fn get(&self, url: Url, accept: &str) -> Result<Response, DicomWebError> {
        let response = self
            .request(Method::GET, url)
            .header(ACCEPT, accept)
            .send()
            .await?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(status_error(response).await)
        }
    }

    async fn get_json_array(&self, url: Url) -> Result<Vec<DicomJson>, DicomWebError> {
        let response = self.get(url, DICOM_JSON).await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(Vec::new());
        }
        let bytes = read_body(response).await?;
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        Ok(DicomJson::parse_array(&bytes)?)
    }

    async fn get_multipart(&self, url: Url, accept: &str) -> Result<Vec<Part>, DicomWebError> {
        let response = self.get(url, accept).await?;
        let declared = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(multipart::boundary_from_content_type);
        let bytes = read_body(response).await?;
        // Static DICOMweb (S3/CloudFront) omits the parameter: read the
        // boundary from the body's opening delimiter.
        let boundary = declared
            .or_else(|| multipart::boundary_from_body(&bytes))
            .ok_or(DicomWebError::MissingBoundary)?;
        Ok(multipart::parse_multipart(&bytes, &boundary)?)
    }
}

async fn status_error(response: Response) -> DicomWebError {
    let status = response.status().as_u16();
    let body = collect_prefix(response.bytes_stream(), MAX_ERROR_BODY_BYTES).await;
    let body = String::from_utf8_lossy(&body).into_owned();
    DicomWebError::Status { status, body }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_data_uris_stay_on_the_configured_server() {
        let c = DicomWebClient::new(DicomWebConfig::single_root(
            "https://viewer.example/dicom-web",
        ));
        let bulk = |uri: &str| c.bulk_url(uri).unwrap().to_string();
        // Orthanc's own address, behind the viewer's proxy: rebased.
        assert_eq!(
            bulk("http://localhost:8042/dicom-web/studies/1/series/2/instances/3/bulk/00281201"),
            "https://viewer.example/dicom-web/studies/1/series/2/instances/3/bulk/00281201"
        );
        // Already under the root: as given.
        assert_eq!(
            bulk("https://viewer.example/dicom-web/studies/1/bulk/x?a=b"),
            "https://viewer.example/dicom-web/studies/1/bulk/x?a=b"
        );
        // Relative: under the root.
        assert_eq!(
            bulk("studies/1/bulk/x"),
            "https://viewer.example/dicom-web/studies/1/bulk/x"
        );
        // Elsewhere, without a study path: as given (no credentials go there).
        assert_eq!(bulk("https://cdn.example/b/42"), "https://cdn.example/b/42");
    }

    #[test]
    fn url_encodes_segments_and_drops_dot_segments() {
        let c = DicomWebClient::new(DicomWebConfig::single_root("https://pacs/dicom-web"));
        let root = &c.config().qido_root.clone();
        // A hostile study UID cannot traverse above the DICOMweb root.
        assert_eq!(
            c.url(root, "studies/../../api/x/series").unwrap().as_str(),
            "https://pacs/dicom-web/studies/api/x/series"
        );
        // A `?` in a UID is encoded, so it cannot inject a query string.
        assert_eq!(
            c.url(root, "studies/1.2.3?inject=1/series")
                .unwrap()
                .as_str(),
            "https://pacs/dicom-web/studies/1.2.3%3Finject=1/series"
        );
        // Normal paths, including the comma-separated frame list, are intact.
        assert_eq!(
            c.url(root, "studies/1.2/series/3.4/instances/5.6/frames/1,2,3")
                .unwrap()
                .as_str(),
            "https://pacs/dicom-web/studies/1.2/series/3.4/instances/5.6/frames/1,2,3"
        );
    }

    #[test]
    fn response_over_the_size_limit_is_detected() {
        assert!(over_limit(Some(MAX_RESPONSE_BYTES + 1), MAX_RESPONSE_BYTES));
        assert!(!over_limit(Some(MAX_RESPONSE_BYTES), MAX_RESPONSE_BYTES));
        assert!(!over_limit(Some(1024), MAX_RESPONSE_BYTES));
        // A response without a declared length is not refused by this guard.
        assert!(!over_limit(None, MAX_RESPONSE_BYTES));
    }

    fn chunks(sizes: &[usize]) -> impl futures::Stream<Item = Result<Vec<u8>, DicomWebError>> {
        let chunks: Vec<_> = sizes
            .iter()
            .enumerate()
            .map(|(i, &n)| Ok(vec![i as u8; n]))
            .collect();
        futures::stream::iter(chunks)
    }

    #[test]
    fn body_is_read_up_to_the_cap() {
        let body =
            futures::executor::block_on(collect_capped(chunks(&[3, 0, 2]), Some(5), 5)).unwrap();
        assert_eq!(body, vec![0, 0, 0, 2, 2]);
    }

    #[test]
    fn body_past_the_cap_is_refused_whatever_its_declared_length() {
        // No length, a false small one, a false huge one: refused as soon
        // as the chunks pass the cap.
        for declared in [None, Some(4), Some(u64::MAX)] {
            let err = futures::executor::block_on(collect_capped(chunks(&[4, 4]), declared, 6))
                .unwrap_err();
            assert!(matches!(err, DicomWebError::TooLarge { bytes: 8 }), "{err}");
        }
    }

    #[test]
    fn body_read_error_is_returned() {
        let stream = futures::stream::iter(vec![
            Ok(vec![1u8]),
            Err(DicomWebError::Http("reset".into())),
        ]);
        let err = futures::executor::block_on(collect_capped(stream, None, 10)).unwrap_err();
        assert!(matches!(err, DicomWebError::Http(_)));
    }

    #[test]
    fn error_body_keeps_only_its_beginning() {
        let prefix = futures::executor::block_on(collect_prefix(chunks(&[3, 3, 3]), 4));
        assert_eq!(prefix, vec![0, 0, 0, 1]);
        let whole = futures::executor::block_on(collect_prefix(chunks(&[2]), 4));
        assert_eq!(whole, vec![0, 0]);
    }

    #[test]
    fn single_root_trims_trailing_slash() {
        let c = DicomWebConfig::single_root("http://pacs/dicom-web/");
        assert_eq!(c.qido_root, "http://pacs/dicom-web");
        assert_eq!(c.wado_root, "http://pacs/dicom-web");
        assert_eq!(c.stow_root, "http://pacs/dicom-web");
        assert_eq!(c.auth_header, None);
    }

    #[test]
    fn with_http_keeps_the_given_configuration() {
        let config = DicomWebConfig {
            auth_header: Some("Bearer a".into()),
            ..DicomWebConfig::single_root("http://pacs/dicom-web")
        };
        let client = DicomWebClient::with_http(config.clone(), reqwest::Client::new());
        assert_eq!(client.config(), &config);
        assert_eq!(client.auth_header().as_deref(), Some("Bearer a"));
    }

    #[test]
    fn clones_share_the_authorization_header() {
        let client = DicomWebClient::new(DicomWebConfig {
            auth_header: Some("Bearer a".into()),
            ..DicomWebConfig::single_root("http://pacs/dicom-web")
        });
        let clone = client.clone();
        assert_eq!(clone.auth_header().as_deref(), Some("Bearer a"));
        client.set_auth_header(Some("Bearer b".into()));
        assert_eq!(clone.auth_header().as_deref(), Some("Bearer b"));
    }

    #[test]
    fn url_within_respects_origin_and_segment_boundaries() {
        let base = "https://a.org/dicomweb";
        assert!(url_within("https://a.org/dicomweb", base));
        assert!(url_within(
            "https://a.org/dicomweb/col/qido/studies?limit=1",
            base
        ));
        assert!(url_within(
            "https://a.org/dicomweb/x",
            "https://a.org/dicomweb/"
        ));
        assert!(url_within("https://a.org/anything", "https://a.org"));
        assert!(url_within("https://A.org:443/dicomweb/x", base));
        for outside in [
            "https://a.org/dicomweb-evil/x",
            "https://a.org/dicom",
            "https://a.org/dicomweb/../admin",
            "https://a.org.evil.com/dicomweb/x",
            "http://a.org/dicomweb/x",
            "https://a.org:8443/dicomweb/x",
            "https://b.org/dicomweb/x",
            "/dicomweb/x",
            "not a url",
        ] {
            assert!(!url_within(outside, base), "{outside}");
        }
        assert!(!url_within("https://a.org/x", "not a url"));
    }

    fn sent_authorization(client: &DicomWebClient, url: &str) -> Option<String> {
        let request = client
            .request(Method::GET, Url::parse(url).unwrap())
            .build()
            .unwrap();
        request
            .headers()
            .get(AUTHORIZATION)
            .map(|v| v.to_str().unwrap().to_owned())
    }

    #[test]
    fn authorization_is_only_sent_within_its_scope() {
        let scoped = DicomWebClient::new(DicomWebConfig {
            auth_header: Some("Bearer a".into()),
            auth_scope: vec!["https://a.org/dicomweb".into()],
            ..DicomWebConfig::single_root("https://a.org/dicomweb/col")
        });
        let inside = "https://a.org/dicomweb/col/studies";
        assert_eq!(
            sent_authorization(&scoped, inside).as_deref(),
            Some("Bearer a")
        );
        assert_eq!(
            sent_authorization(&scoped, "https://b.org/dicomweb/col/studies"),
            None
        );
        assert_eq!(
            sent_authorization(&scoped, "https://a.org/other/studies"),
            None
        );

        // Without a scope (OIDC, static token), every request carries it.
        let open = DicomWebClient::new(DicomWebConfig {
            auth_header: Some("Bearer a".into()),
            ..DicomWebConfig::single_root("https://a.org/dicomweb/col")
        });
        assert_eq!(
            sent_authorization(&open, "https://b.org/x").as_deref(),
            Some("Bearer a")
        );
    }

    /// Serves one canned HTTP response on a local port; returns its root URL.
    fn serve_once(head: &'static str, body: &'static [u8]) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let root = format!("http://{}/dicomweb", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                request.extend_from_slice(&buf[..n]);
            }
            let response = format!(
                "{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        });
        root
    }

    #[tokio::test]
    async fn frames_without_a_boundary_parameter_use_the_body_delimiter() {
        // As served by static DICOMweb on S3/CloudFront (OHIF demo server).
        let root = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: multipart/related",
            b"--BOUNDARY_07c9\r\nContent-Type: application/octet-stream;transfer-syntax=1.2.840.10008.1.2.4.70\r\n\r\nAB\r\n--BOUNDARY_07c9--",
        );
        let client = DicomWebClient::new(DicomWebConfig::single_root(&root));
        let frames = client
            .retrieve_encoded_frames("1", "2", "3", &[1], true)
            .await
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].transfer_syntax.as_deref(),
            Some("1.2.840.10008.1.2.4.70")
        );
        assert_eq!(frames[0].data, b"AB");
    }

    #[tokio::test]
    async fn the_syntax_of_a_frame_is_its_part_s_own() {
        // The envelope's `*` (IDC) says nothing; a part without a parameter
        // or with `*` gives none, for the caller to decide.
        let root = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: multipart/related; type=\"application/octet-stream\"; transfer-syntax=*; boundary=B",
            b"--B\r\nContent-Type: application/octet-stream; transfer-syntax=1.2.840.10008.1.2.4.80\r\n\r\nAB\r\n--B\r\nContent-Type: application/octet-stream\r\n\r\nCD\r\n--B\r\nContent-Type: application/octet-stream; transfer-syntax=*\r\n\r\nEF\r\n--B--",
        );
        let client = DicomWebClient::new(DicomWebConfig::single_root(&root));
        let frames = client
            .retrieve_encoded_frames("1", "2", "3", &[1, 2, 3], true)
            .await
            .unwrap();
        let syntaxes: Vec<_> = frames
            .iter()
            .map(|f| f.transfer_syntax.as_deref())
            .collect();
        assert_eq!(syntaxes, [Some("1.2.840.10008.1.2.4.80"), None, None]);
        assert_eq!(frames[1].data, b"CD");
    }

    #[tokio::test]
    async fn bulk_data_parts_are_all_kept_in_order() {
        // As Orthanc answers for an encapsulated Pixel Data: the empty Basic
        // Offset Table, then one part per fragment.
        let root = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: multipart/related; type=\"application/octet-stream\"; boundary=B",
            b"--B\r\nContent-Type: application/octet-stream\r\n\r\n\r\n--B\r\nContent-Type: application/octet-stream\r\n\r\nAB\r\n--B\r\nContent-Type: application/octet-stream\r\n\r\nCD\r\n--B--",
        );
        let client = DicomWebClient::new(DicomWebConfig::single_root(&root));
        let mut seen = Vec::new();
        let parts = client
            .retrieve_bulk_parts("studies/1/bulk/7fe00010", 1 << 20, &mut |n, _| seen.push(n))
            .await
            .unwrap();
        assert_eq!(parts, [b"".to_vec(), b"AB".to_vec(), b"CD".to_vec()]);
        // Progress went up to the whole body.
        assert!(seen.windows(2).all(|w| w[0] <= w[1]));
        assert!(seen.last().copied().unwrap_or(0) > 0);
        // The first part alone, as before, for a palette's table.
        let root = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: multipart/related; boundary=B",
            b"--B\r\n\r\nAB\r\n--B\r\n\r\nCD\r\n--B--",
        );
        let client = DicomWebClient::new(DicomWebConfig::single_root(&root));
        assert_eq!(client.retrieve_bulk_data("bulk").await.unwrap(), b"AB");
    }

    #[tokio::test]
    async fn raw_bulk_data_is_one_part() {
        let root = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream",
            b"\x00\x00\x00\x01\x67",
        );
        let client = DicomWebClient::new(DicomWebConfig::single_root(&root));
        let parts = client
            .retrieve_bulk_parts("bulk", 1 << 20, &mut |_, _| {})
            .await
            .unwrap();
        assert_eq!(parts, [vec![0, 0, 0, 1, 0x67]]);
    }

    #[tokio::test]
    async fn video_bodies_past_their_cap_are_refused_while_received() {
        let root = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream",
            b"0123456789",
        );
        let client = DicomWebClient::new(DicomWebConfig::single_root(&root));
        let refused = client
            .retrieve_bulk_parts("bulk", 4, &mut |_, _| {})
            .await
            .unwrap_err();
        assert!(
            matches!(refused, DicomWebError::TooLarge { .. }),
            "{refused:?}"
        );
        // The Part 10 instance too, its announced size said to the progress.
        let root = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: multipart/related; type=\"application/dicom\"; boundary=B",
            b"--B\r\nContent-Type: application/dicom\r\n\r\nDICM\r\n--B--",
        );
        let client = DicomWebClient::new(DicomWebConfig::single_root(&root));
        let mut total = None;
        let file = client
            .retrieve_instance_capped("1", "2", "3", 1 << 20, &mut |_, t| total = t)
            .await
            .unwrap();
        assert_eq!(file, b"DICM");
        assert!(total.is_some_and(|t| t > 4));
        let root = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: multipart/related; type=\"application/dicom\"; boundary=B",
            b"--B\r\nContent-Type: application/dicom\r\n\r\nDICM\r\n--B--",
        );
        let client = DicomWebClient::new(DicomWebConfig::single_root(&root));
        let refused = client
            .retrieve_instance_capped("1", "2", "3", 3, &mut |_, _| {})
            .await
            .unwrap_err();
        assert!(
            matches!(refused, DicomWebError::TooLarge { .. }),
            "{refused:?}"
        );
    }

    #[test]
    fn progress_follows_the_chunks() {
        let mut seen = Vec::new();
        let body = futures::executor::block_on(collect_with_progress(
            chunks(&[3, 0, 2]),
            Some(5),
            5,
            &mut |n, total| seen.push((n, total)),
        ))
        .unwrap();
        assert_eq!(body.len(), 5);
        assert_eq!(seen, [(3, Some(5)), (3, Some(5)), (5, Some(5))]);
    }
}
