//! Fetching the stream of a video instance (BF-13, decision 4 as task 0
//! corrected it): the bulk data of Pixel Data, every part (Orthanc sends the
//! empty Basic Offset Table, then one part per fragment); else the Part 10
//! instance (the only way for a syntax the server does not know, `.102.1`
//! on Orthanc); else frame 1 in its stored syntax, asked once (Orthanc
//! refuses frames of a video). No frame request ever goes through the
//! download queue, and nothing is transcoded. At most `MAX_VIDEO_BYTES` are
//! received. The parts are put together and indexed in a worker
//! (`decode_worker::index_video_off_thread`): the video parsers stay out of
//! the page's modules, and a long video does not hold the page.
//!
//! The video cell lives in the media cells' module (`media_cell`), which has
//! no DICOMweb client: it asks the app ([`VideoFetch`], made by
//! `media_host::video_source`), which receives the stream into JS arrays
//! that go on to the worker as they are.

use js_sys::{Array, Function, Promise, Uint8Array, Uint32Array};
use oxideviewer_core::study::InstanceMeta;
use oxideviewer_core::video::{MAX_VIDEO_BYTES, TimingHints};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::decode_worker::{
    SoftwareDecoder, VideoJobOptions, VideoPayload, VideoPayloadKind, VideoResult, get,
    index_video_off_thread,
};
use crate::i18n::trf;
use crate::video::{Retrieval, retrieval_steps};

/// How the media cells' module gets a video's stream: functions of the app,
/// which has the DICOMweb client.
///
/// - `bulk(uri, max, onProgress)` → `{bytes, lengths}`: the parts of the
///   bulk data end to end, and their lengths;
/// - `part10(seriesUid, sopUid, max, onProgress)` → the bytes of the file;
/// - `frame(seriesUid, sopUid)` → `[bytes, syntax | null]` of frame 1 in its
///   stored syntax, or `null` for an empty answer;
/// - `workerModule()` → the decoding worker's compiled module.
///
/// `onProgress(received, total | null)` follows a download. A rejection is
/// `[message, tooLarge]`: past `max` bytes, no other way is tried.
#[derive(Clone)]
pub struct VideoFetch {
    bulk: Function,
    part10: Function,
    frame: Function,
    worker_module: Function,
}

/// A rejection: its message, and whether the stream was too large.
fn rejection(e: JsValue) -> (String, bool) {
    match e.dyn_ref::<Array>() {
        Some(a) => (
            a.get(0).as_string().unwrap_or_default(),
            a.get(1).as_bool() == Some(true),
        ),
        None => (e.as_string().unwrap_or_default(), false),
    }
}

async fn call(f: &Function, args: &[JsValue]) -> Result<JsValue, (String, bool)> {
    let promise = f
        .apply(&JsValue::NULL, &args.iter().collect::<Array>())
        .map_err(rejection)?;
    JsFuture::from(Promise::from(promise))
        .await
        .map_err(rejection)
}

impl VideoFetch {
    pub fn from_js(source: &JsValue) -> Option<VideoFetch> {
        let f = |name| get(source, name).dyn_into::<Function>().ok();
        Some(VideoFetch {
            bulk: f("bulk")?,
            part10: f("part10")?,
            frame: f("frame")?,
            worker_module: f("workerModule")?,
        })
    }
}

/// The stream of `meta` by way `step`, its syntax when known; `Ok(None)`
/// when that way has nothing (the next is tried), `Err` to stop there.
async fn source_by(
    fetch: &VideoFetch,
    meta: &InstanceMeta,
    step: &Retrieval,
    progress: &JsValue,
    why: &mut Vec<String>,
) -> Result<Option<(VideoPayload, Option<String>)>, String> {
    let max = JsValue::from_f64(MAX_VIDEO_BYTES as f64);
    let series: JsValue = meta.series_uid.as_str().into();
    let sop: JsValue = meta.sop_instance_uid.as_str().into();
    match step {
        Retrieval::BulkData(uri) => {
            match call(&fetch.bulk, &[uri.as_str().into(), max, progress.clone()]).await {
                Ok(parts) => {
                    let bytes = get(&parts, "bytes").dyn_into::<Uint8Array>().ok();
                    let lengths = get(&parts, "lengths").dyn_into::<Uint32Array>().ok();
                    match (bytes, lengths) {
                        (Some(bytes), Some(lengths)) if bytes.length() > 0 => Ok(Some((
                            VideoPayload {
                                kind: VideoPayloadKind::BulkParts,
                                bytes,
                                lengths: Some(lengths),
                            },
                            meta.stored_syntax(),
                        ))),
                        _ => {
                            why.push("bulk data: empty".to_owned());
                            Ok(None)
                        }
                    }
                }
                Err((e, true)) => Err(e),
                Err((e, false)) => {
                    why.push(format!("bulk data: {e}"));
                    Ok(None)
                }
            }
        }
        Retrieval::Part10 => match call(&fetch.part10, &[series, sop, max, progress.clone()]).await
        {
            Ok(file) => match file.dyn_into::<Uint8Array>() {
                Ok(bytes) => Ok(Some((
                    VideoPayload {
                        kind: VideoPayloadKind::Part10,
                        bytes,
                        lengths: None,
                    },
                    None,
                ))),
                Err(_) => {
                    why.push("instance: unreadable answer".to_owned());
                    Ok(None)
                }
            },
            Err((e, true)) => Err(e),
            Err((e, false)) => {
                why.push(format!("instance: {e}"));
                Ok(None)
            }
        },
        Retrieval::Frame => match call(&fetch.frame, &[series, sop]).await {
            Ok(frame) => match frame.dyn_ref::<Array>() {
                Some(pair) => match pair.get(0).dyn_into::<Uint8Array>() {
                    Ok(bytes) => {
                        let syntax = pair.get(1).as_string().or_else(|| meta.stored_syntax());
                        Ok(Some((
                            VideoPayload {
                                kind: VideoPayloadKind::Stream,
                                bytes,
                                lengths: None,
                            },
                            syntax,
                        )))
                    }
                    Err(_) => {
                        why.push("frame 1: unreadable answer".to_owned());
                        Ok(None)
                    }
                },
                None => {
                    why.push("frame 1: empty answer".to_owned());
                    Ok(None)
                }
            },
            Err((e, _)) => {
                why.push(format!("frame 1: {e}"));
                Ok(None)
            }
        },
    }
}

/// Fetches and indexes the video of `meta`, `progress` following the
/// download; the stream kept for a download when `keep` (`allowDownload`).
/// An MPEG-2 video comes with the worker that indexed it, which decodes it
/// (`SoftwareDecoder`).
pub async fn fetch_video(
    fetch: &VideoFetch,
    meta: &InstanceMeta,
    keep: bool,
    mut progress: impl FnMut(u64, Option<u64>) + 'static,
) -> Result<(VideoResult, SoftwareDecoder), String> {
    let hints = TimingHints::from_meta(meta);
    // Kept until the end: the app calls it while it downloads.
    let progress_closure =
        Closure::<dyn FnMut(f64, JsValue)>::new(move |received: f64, total: JsValue| {
            progress(received as u64, total.as_f64().map(|t| t as u64));
        });
    let on_progress: JsValue = progress_closure.as_ref().clone();
    let mut why = Vec::new();
    let mut module = None;
    for step in retrieval_steps(meta) {
        let source = source_by(fetch, meta, &step, &on_progress, &mut why)
            .await
            .map_err(|e| trf("Vidéo introuvable : {e}", &[("e", e)]))?;
        let Some((payload, syntax)) = source else {
            continue;
        };
        if module.is_none() {
            module = Some(call(&fetch.worker_module, &[]).await.map_err(|(e, _)| e)?);
        }
        let Some(module) = &module else { continue };
        let options = VideoJobOptions {
            syntax,
            hints: hints.clone(),
            keep,
        };
        let (result, software) = index_video_off_thread(payload, &options, module).await?;
        // No video stream in what that way gave: the next one may have it.
        if result.unusable && step != Retrieval::Frame {
            why.push(format!("{step:?}: no video stream"));
            continue;
        }
        return Ok((result, software));
    }
    Err(trf("Vidéo introuvable : {e}", &[("e", why.join(" ; "))]))
}
