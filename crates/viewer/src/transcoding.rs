//! What a cell says about how its frames come when they cannot be decoded
//! here (EF-02.4): the server transcodes a syntax without local codec, or
//! refuses to; and the rules of the request loop of a frame
//! (`fetch_frame`), apart from the browser so that they are tested
//! natively. `data::retrieve_frame` gives it the requests and the decoder.

use std::cell::{Cell, RefCell};

use oxideviewer_core::image::codec::{frame_syntax, is_supported, ts};
use oxideviewer_core::study::PixelModule;
use oxideviewer_dicomweb::EncodedFrame;

use crate::data::FetchError;
use crate::decode_worker::{DecodeFailure, DecodeTimes};
use crate::i18n::{tr, trf};

/// Why the frames of a series are transcoded by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    /// The stored transfer syntax (UID).
    pub syntax: String,
    /// Why it is not decoded here, as the codec said.
    pub reason: String,
}

impl Fallback {
    /// The text of the cell's notice.
    pub fn text(&self) -> String {
        fallback_text(&self.syntax, &self.reason)
    }
}

/// What an HTTP status answered to a request for frames transcoded to
/// Explicit VR Little Endian says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscodingStatus {
    /// 400, 406, 415, 501: the server will not transcode them; said at once.
    Refused,
    /// 500: a passing failure, retried as usual (`loader::MAX_ATTEMPTS`),
    /// and a refusal once the attempts of a frame without local decoder
    /// are spent: Orthanc 1.13 answers 500 `Not implemented yet` to every
    /// HTJ2K frame asked transcoded.
    RefusedIfRepeated,
    /// Anything else (502, 503, 504…): a passing failure.
    Passing,
}

/// What `status` says of a request for transcoded frames.
pub fn transcoding_status(status: u16) -> TranscodingStatus {
    match status {
        400 | 406 | 415 | 501 => TranscodingStatus::Refused,
        500 => TranscodingStatus::RefusedIfRepeated,
        _ => TranscodingStatus::Passing,
    }
}

/// How the frames of a series come: in their stored transfer syntax or
/// transcoded by the server, and which syntax they are stored in.
#[derive(Debug, Default)]
pub struct FrameSyntax {
    /// Unknown until the first frame is decoded, true once one was decoded
    /// here as stored (and never again after it turned false), false once
    /// a frame had no local codec (the server then transcodes the next
    /// ones to Explicit VR Little Endian).
    pub stored: Cell<Option<bool>>,
    /// The stored syntax, as the frames requested in it said: a transcoded
    /// colour frame is read knowing what the server converted
    /// (`core::image::color::effective_photometric`).
    pub syntax: RefCell<Option<String>>,
    /// Why the server transcodes, set with `stored = Some(false)`.
    pub fallback: RefCell<Option<Fallback>>,
    /// Set when the server refused to transcode. The frames are then asked
    /// in their stored syntax again: those decoded here display, those
    /// without local decoder fail at once with it, never asked transcoded
    /// again.
    pub refused: RefCell<Option<String>>,
    /// What decoding the frames cost in the workers, per syntax, while
    /// `decode_worker::time_decoding` is on (`?debug=1`).
    pub times: RefCell<DecodeTimes>,
}

impl FrameSyntax {
    /// A frame was decoded here as stored: the frames come as stored,
    /// unless another one already had no local decoder (frames in flight
    /// finish after it).
    pub fn decoded_as_stored(&self) {
        if self.stored.get().is_none() {
            self.stored.set(Some(true));
        }
    }

    /// A frame in `syntax` had no local decoder, for `reason`: the next
    /// frames are asked transcoded.
    pub fn unsupported(&self, syntax: String, reason: String) {
        self.fallback
            .borrow_mut()
            .get_or_insert(Fallback { syntax, reason });
        self.stored.set(Some(false));
    }

    /// The server refused to transcode: `refusal` says why, the first one
    /// is kept.
    pub fn refuse(&self, refusal: String) -> String {
        self.refused.borrow_mut().get_or_insert(refusal).clone()
    }

    /// What a frame given up after its last attempt failed with `error`
    /// shows; a transcoding failure that is a refusal once repeated
    /// (`FetchError::Refusable`) refuses the series.
    pub fn given_up(&self, error: FetchError) -> String {
        match error {
            FetchError::Refusable { refusal, .. } => self.refuse(refusal),
            FetchError::Transient(e) | FetchError::Permanent(e) => e,
        }
    }

    /// The `data-frames` attribute of a cell: `stored`, `transcoded`,
    /// `refused` (the server refused to transcode: frames as stored, those
    /// without local decoder fail), empty until known.
    pub fn label(&self) -> &'static str {
        if self.refused.borrow().is_some() {
            return "refused";
        }
        match self.stored.get() {
            Some(true) => "stored",
            Some(false) => "transcoded",
            None => "",
        }
    }

    /// The syntax the server is asked to transcode, and why, for the
    /// messages: the fallback's, else the series' stored syntax, else the
    /// instance's (`meta_syntax`).
    fn transcoded_from(&self, meta_syntax: Option<&str>) -> (String, String) {
        if let Some(f) = self.fallback.borrow().as_ref() {
            return (f.syntax.clone(), f.reason.clone());
        }
        let syntax = self.syntax.borrow().clone();
        (
            syntax
                .or_else(|| meta_syntax.map(str::to_owned))
                .unwrap_or_default(),
            String::new(),
        )
    }
}

/// How a frame is asked of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// In its stored transfer syntax (`transfer-syntax=*`), decoded here.
    Stored,
    /// Transcoded by the server to Explicit VR Little Endian.
    Transcoded,
}

/// Why a request for a frame failed: an HTTP status and the error's text,
/// or anything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestFailure {
    Status { status: u16, text: String },
    Other(FetchError),
}

/// What one call of `fetch_frame` did for its frame so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attempt {
    pub asked_stored: bool,
    pub asked_transcoded: bool,
    /// Its bytes as stored have no local decoder.
    pub unsupported: bool,
}

/// What `fetch_frame` does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Ask(Request),
    /// The server refused to transcode and this frame has no local
    /// decoder: it fails with the refusal, nothing asked.
    Refused,
    /// Nothing left to ask in this call: the last failure stands.
    Spent,
}

/// The next step of a frame's call, from the series' state (`transcoded`:
/// a frame had no local decoder; `refused`: the server refused to
/// transcode) and what the call did. Each request is made at most once per
/// call: a frame asked transcoded because of the series and refused (or
/// answered 500) is asked as stored, and decoded here if it can be; after
/// a refusal, every frame is asked as stored, and one without local
/// decoder fails at once.
pub fn next_step(transcoded: bool, refused: bool, attempt: Attempt) -> Step {
    if attempt.unsupported {
        return match (refused, attempt.asked_transcoded) {
            (true, _) => Step::Refused,
            (false, false) => Step::Ask(Request::Transcoded),
            (false, true) => Step::Spent,
        };
    }
    if transcoded && !refused && !attempt.asked_transcoded {
        Step::Ask(Request::Transcoded)
    } else if !attempt.asked_stored {
        Step::Ask(Request::Stored)
    } else {
        Step::Spent
    }
}

/// One frame, by `request` (which also calls the `received` callback of the
/// caller) and `decode` (transfer syntax of the bytes, stored syntax,
/// bytes), following `next_step`: asked in its stored syntax and decoded
/// here, or transcoded by the server once a frame of the series had no
/// local decoder (`syntax` records it and why). A transcoding refusal
/// (`transcoding_status`) is recorded once for the series; a 500 is a
/// `FetchError::Refusable` for a frame without local decoder, which
/// `FrameSyntax::given_up` turns into a refusal after its last attempt.
pub async fn fetch_frame<T>(
    syntax: &FrameSyntax,
    pixel: &PixelModule,
    meta_syntax: Option<&str>,
    series_uid: &str,
    request: impl AsyncFn(Request) -> Result<EncodedFrame, RequestFailure>,
    decode: impl AsyncFn(String, Option<String>, Vec<u8>) -> (Result<T, DecodeFailure>, Option<f64>),
) -> Result<T, FetchError> {
    let mut attempt = Attempt::default();
    // A transcoding failure kept while the frame is asked as stored.
    let mut last: Option<FetchError> = None;
    loop {
        let transcoded = syntax.stored.get() == Some(false);
        let refused = syntax.refused.borrow().clone();
        let asked = match next_step(transcoded, refused.is_some(), attempt) {
            Step::Ask(asked) => asked,
            Step::Refused => return Err(FetchError::Permanent(refused.unwrap_or_default())),
            Step::Spent => {
                return Err(last.unwrap_or_else(|| {
                    FetchError::Transient("frame demandée sans réponse".into())
                }));
            }
        };
        match asked {
            Request::Stored => attempt.asked_stored = true,
            Request::Transcoded => attempt.asked_transcoded = true,
        }
        let encoded = match (asked, request(asked).await) {
            (_, Ok(encoded)) => encoded,
            (Request::Stored, Err(RequestFailure::Status { text, .. })) => {
                return Err(FetchError::Transient(text));
            }
            (Request::Stored, Err(RequestFailure::Other(e))) => return Err(e),
            (Request::Transcoded, Err(RequestFailure::Status { status, text })) => {
                let (uid, reason) = syntax.transcoded_from(meta_syntax);
                let refusal = refusal_text(&uid, &reason, status);
                match transcoding_status(status) {
                    TranscodingStatus::Refused => {
                        leptos::logging::warn!("{series_uid} : {refusal} — {text}");
                        syntax.refuse(refusal);
                        continue;
                    }
                    TranscodingStatus::RefusedIfRepeated => {
                        let failure = FetchError::Refusable {
                            error: transcoded_failure_text(&uid, &text),
                            refusal,
                        };
                        if attempt.unsupported {
                            return Err(failure);
                        }
                        last = Some(failure);
                        continue;
                    }
                    TranscodingStatus::Passing => {
                        return Err(FetchError::Transient(transcoded_failure_text(&uid, &text)));
                    }
                }
            }
            (Request::Transcoded, Err(RequestFailure::Other(FetchError::Transient(e)))) => {
                let (uid, _) = syntax.transcoded_from(meta_syntax);
                return Err(FetchError::Transient(transcoded_failure_text(&uid, &e)));
            }
            (Request::Transcoded, Err(RequestFailure::Other(e))) => return Err(e),
        };
        let as_stored = asked == Request::Stored;
        // The part's parameter, else what the length says, else the syntax
        // asked for: as stored, the metadata's; transcoded, Explicit LE.
        let otherwise = if as_stored {
            meta_syntax
        } else {
            Some(ts::EXPLICIT_LE)
        };
        let Some(transfer_syntax) = frame_syntax(
            encoded.transfer_syntax.as_deref(),
            encoded.data.len(),
            pixel,
            otherwise,
        ) else {
            return Err(FetchError::Permanent(unknown_syntax_text()));
        };
        if as_stored {
            *syntax.syntax.borrow_mut() = Some(transfer_syntax.clone());
        }
        let stored_syntax = meta_syntax
            .map(str::to_owned)
            .or_else(|| syntax.syntax.borrow().clone());
        let (decoded, ms) = decode(transfer_syntax.clone(), stored_syntax, encoded.data).await;
        match decoded {
            Ok(frame) => {
                if let Some(ms) = ms {
                    syntax.times.borrow_mut().record(&transfer_syntax, ms);
                }
                if as_stored {
                    syntax.decoded_as_stored();
                }
                return Ok(frame);
            }
            Err(DecodeFailure::Unsupported(e)) if as_stored => {
                if syntax.refused.borrow().is_none() {
                    leptos::logging::log!(
                        "{series_uid} : pas de décodeur local ({e}), transcodage par le serveur"
                    );
                }
                attempt.unsupported = true;
                syntax.unsupported(transfer_syntax, e);
            }
            Err(e) => return Err(FetchError::Permanent(e.to_string())),
        }
    }
}

/// The name PS3.6 gives syntax `uid`, with the UID; the UID alone when it
/// has none.
pub fn syntax_label(uid: &str) -> String {
    match ts::name(uid) {
        Some(name) => format!("{name} ({uid})"),
        None => uid.to_owned(),
    }
}

/// Why `uid` is not decoded here: no codec for the syntax at all, or the
/// codec's own reason for a variant it does not read.
fn reason_text(uid: &str, reason: &str) -> String {
    if !is_supported(uid) || reason.trim().is_empty() {
        tr("pas de décodeur local").to_owned()
    } else {
        trf(
            "pas de décodeur local pour cette variante : {reason}",
            &[("reason", reason.to_owned())],
        )
    }
}

/// The notice of a series whose frames the server transcodes.
pub fn fallback_text(uid: &str, reason: &str) -> String {
    trf(
        "Décodé par le serveur : {syntax} — {reason}",
        &[
            ("syntax", syntax_label(uid)),
            ("reason", reason_text(uid, reason)),
        ],
    )
}

/// Why no frame of a series displays: no local decoder, and the server
/// answered `status` to the request for transcoded frames.
pub fn refusal_text(uid: &str, reason: &str, status: u16) -> String {
    trf(
        "{syntax} : {reason}, et le serveur refuse de transcoder (HTTP {status})",
        &[
            ("syntax", syntax_label(uid)),
            ("reason", reason_text(uid, reason)),
            ("status", status.to_string()),
        ],
    )
}

/// A transcoded frame that failed otherwise (network, 502…504): the
/// error, naming the syntax the server was asked to transcode.
pub fn transcoded_failure_text(uid: &str, error: &str) -> String {
    trf(
        "{syntax}, transcodé par le serveur : {e}",
        &[("syntax", syntax_label(uid)), ("e", error.to_owned())],
    )
}

/// A frame whose part has no `transfer-syntax` parameter, whose length is
/// not a native frame's, and whose instance's metadata do not say how it
/// is stored.
pub fn unknown_syntax_text() -> String {
    tr("le serveur n'a pas donné la syntaxe de transfert de la frame").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, set_lang};
    use std::cell::RefCell;

    #[test]
    fn refusal_statuses() {
        for status in [400, 406, 415, 501] {
            assert_eq!(
                transcoding_status(status),
                TranscodingStatus::Refused,
                "{status}"
            );
        }
        // Orthanc's HTJ2K, and any passing 500: retried first.
        assert_eq!(
            transcoding_status(500),
            TranscodingStatus::RefusedIfRepeated
        );
        for status in [200, 401, 403, 404, 408, 429, 502, 503, 504] {
            assert_eq!(
                transcoding_status(status),
                TranscodingStatus::Passing,
                "{status}"
            );
        }
    }

    /// A frame as a fake server holds it: decoded here as stored or not
    /// (a variant without local decoder), and what its transcoding gives
    /// (a frame of this many bytes without `transfer-syntax`, or a status).
    #[derive(Clone, Copy)]
    struct Frame {
        local: bool,
        transcode: Result<usize, u16>,
    }

    const LOCAL: Frame = Frame {
        local: true,
        transcode: Ok(4),
    };

    fn variant(transcode: Result<usize, u16>) -> Frame {
        Frame {
            local: false,
            transcode,
        }
    }

    /// 2 × 2, 8 bits: a native frame is 4 bytes.
    fn pixel() -> PixelModule {
        PixelModule {
            rows: 2,
            columns: 2,
            samples_per_pixel: 1,
            photometric: oxideviewer_core::study::Photometric::Monochrome2,
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            signed: false,
            planar_configuration: 0,
            number_of_frames: 1,
        }
    }

    /// What one call of `fetch_frame` gave for `frame`, what it asked and
    /// the syntaxes it decoded.
    struct Run {
        result: Result<&'static str, FetchError>,
        asked: Vec<Request>,
        decoded: Vec<String>,
    }

    fn run(syntax: &FrameSyntax, frame: Frame, meta_syntax: Option<&str>) -> Run {
        let asked = RefCell::new(Vec::new());
        let decoded = RefCell::new(Vec::new());
        let request = async |r: Request| {
            asked.borrow_mut().push(r);
            match (r, frame.transcode) {
                (Request::Stored, _) => Ok(EncodedFrame {
                    transfer_syntax: Some(ts::JPEG_LS_LOSSLESS.into()),
                    data: vec![0; 10],
                }),
                (Request::Transcoded, Ok(len)) => Ok(EncodedFrame {
                    transfer_syntax: None,
                    data: vec![0; len],
                }),
                (Request::Transcoded, Err(status)) => Err(RequestFailure::Status {
                    status,
                    text: format!("server answered {status}"),
                }),
            }
        };
        let decode = async |uid: String, _: Option<String>, _: Vec<u8>| {
            decoded.borrow_mut().push(uid.clone());
            let result = if uid == ts::EXPLICIT_LE {
                Ok("transcoded")
            } else if frame.local {
                Ok("local")
            } else {
                Err(DecodeFailure::Unsupported("variant".into()))
            };
            (result, None)
        };
        let result = futures::executor::block_on(fetch_frame(
            syntax,
            &pixel(),
            meta_syntax,
            "series",
            request,
            decode,
        ));
        Run {
            result,
            asked: asked.into_inner(),
            decoded: decoded.into_inner(),
        }
    }

    use Request::{Stored, Transcoded};

    #[test]
    fn a_refusal_keeps_the_frames_decoded_here() {
        set_lang(Lang::Fr);
        let syntax = FrameSyntax::default();
        let b = run(&syntax, LOCAL, None);
        assert_eq!((b.result, b.asked), (Ok("local"), vec![Stored]));
        assert_eq!(syntax.label(), "stored");
        // The variant: asked transcoded, refused (406).
        let a = run(&syntax, variant(Err(406)), None);
        assert_eq!(a.asked, vec![Stored, Transcoded]);
        let Err(FetchError::Permanent(refusal)) = a.result else {
            panic!("{:?}", a.result);
        };
        assert!(
            refusal.ends_with("refuse de transcoder (HTTP 406)"),
            "{refusal}"
        );
        assert_eq!(syntax.refused.borrow().as_deref(), Some(refusal.as_str()));
        assert_eq!(syntax.label(), "refused");
        // The next frames are asked as stored again and decoded here.
        let c = run(&syntax, LOCAL, None);
        assert_eq!((c.result, c.asked), (Ok("local"), vec![Stored]));
        // The variant again: as stored, then the refusal, never transcoded.
        let again = run(&syntax, variant(Err(406)), None);
        assert_eq!(again.asked, vec![Stored]);
        assert_eq!(again.result, Err(FetchError::Permanent(refusal.clone())));
        assert_eq!(syntax.label(), "refused");
    }

    #[test]
    fn a_frame_asked_transcoded_for_its_series_is_decoded_here_after_a_refusal() {
        // A frame of the series had no local decoder, the refusal has not
        // come yet: this one is asked transcoded, refused, then as stored.
        set_lang(Lang::Fr);
        let syntax = FrameSyntax::default();
        syntax.unsupported(ts::JPEG_LS_LOSSLESS.into(), "variant".into());
        let d = run(
            &syntax,
            Frame {
                local: true,
                transcode: Err(415),
            },
            None,
        );
        assert_eq!((d.result, d.asked), (Ok("local"), vec![Transcoded, Stored]));
        assert!(syntax.refused.borrow().is_some());
    }

    #[test]
    fn a_frame_in_flight_never_undoes_the_fallback() {
        let syntax = FrameSyntax::default();
        syntax.decoded_as_stored();
        assert_eq!(syntax.stored.get(), Some(true));
        syntax.unsupported(ts::HTJ2K.into(), "variant".into());
        // A frame asked as stored before the fallback, decoded after it.
        syntax.decoded_as_stored();
        assert_eq!(syntax.stored.get(), Some(false));
        assert_eq!(syntax.label(), "transcoded");
        let next = run(&syntax, LOCAL, None);
        assert_eq!(next.asked, vec![Transcoded]);
    }

    #[test]
    fn a_500_refuses_once_the_attempts_are_spent() {
        set_lang(Lang::Fr);
        let syntax = FrameSyntax::default();
        // The variant: retried, not refused yet.
        let a = run(&syntax, variant(Err(500)), None);
        assert_eq!(a.asked, vec![Stored, Transcoded]);
        let Err(refusable @ FetchError::Refusable { .. }) = a.result else {
            panic!("{:?}", a.result);
        };
        assert!(refusable.to_string().contains("server answered 500"));
        assert_eq!(syntax.label(), "transcoded");
        // A frame asked transcoded for its series and answered 500: asked
        // as stored, decoded here.
        let e = run(
            &syntax,
            Frame {
                local: true,
                transcode: Err(500),
            },
            None,
        );
        assert_eq!((e.result, e.asked), (Ok("local"), vec![Transcoded, Stored]));
        // Another variant: as stored too, then the 500 stands.
        let f = run(&syntax, variant(Err(500)), None);
        assert_eq!(f.asked, vec![Transcoded, Stored]);
        assert!(matches!(f.result, Err(FetchError::Refusable { .. })));
        assert!(syntax.refused.borrow().is_none());
        // Its last attempt spent: the series is refused, said once.
        let shown = syntax.given_up(refusable);
        assert!(
            shown.ends_with("refuse de transcoder (HTTP 500)"),
            "{shown}"
        );
        assert_eq!(syntax.label(), "refused");
        let again = run(&syntax, variant(Err(500)), None);
        assert_eq!(again.asked, vec![Stored]);
        assert_eq!(again.result, Err(FetchError::Permanent(shown)));
        // 502…504 stay passing failures, never a refusal.
        let other = FrameSyntax::default();
        let g = run(&other, variant(Err(503)), None);
        assert_eq!(g.asked, vec![Stored, Transcoded]);
        let Err(passing @ FetchError::Transient(_)) = g.result else {
            panic!("{:?}", g.result);
        };
        assert!(other.given_up(passing).contains("server answered 503"));
        assert!(other.refused.borrow().is_none());
    }

    #[test]
    fn a_transcoded_frame_without_parameter_is_explicit_le() {
        // Asked transcoded, no `transfer-syntax`, a length that is not a
        // native frame's (5 bytes for 4): what was asked, not the stored
        // syntax of the metadata.
        let syntax = FrameSyntax::default();
        syntax.unsupported(ts::HTJ2K.into(), "variant".into());
        let frame = variant(Ok(5));
        let t = run(&syntax, frame, Some(ts::HTJ2K));
        assert_eq!(t.asked, vec![Transcoded]);
        assert_eq!(t.decoded, vec![ts::EXPLICIT_LE.to_owned()]);
        assert_eq!(t.result, Ok("transcoded"));
        // As stored, the metadata's syntax.
        let fresh = FrameSyntax::default();
        let request = async |_: Request| {
            Ok(EncodedFrame {
                transfer_syntax: None,
                data: vec![0; 5],
            })
        };
        let seen = RefCell::new(None);
        let decode = async |uid: String, _: Option<String>, _: Vec<u8>| {
            *seen.borrow_mut() = Some(uid);
            (Ok(()), None)
        };
        futures::executor::block_on(fetch_frame(
            &fresh,
            &pixel(),
            Some(ts::HTJ2K),
            "series",
            request,
            decode,
        ))
        .unwrap();
        assert_eq!(seen.into_inner().as_deref(), Some(ts::HTJ2K));
    }

    #[test]
    fn fallback_text_names_the_syntax() {
        set_lang(Lang::Fr);
        // A variant the codec does not read: its reason.
        assert_eq!(
            fallback_text(
                ts::JPEG_LS_NEAR_LOSSLESS,
                "JPEG-LS : transformée couleur HP"
            ),
            "Décodé par le serveur : JPEG-LS Lossy (Near-Lossless) Image Compression \
             (1.2.840.10008.1.2.4.81) — pas de décodeur local pour cette variante : \
             JPEG-LS : transformée couleur HP"
        );
        // A syntax without codec here: said once, not the codec's message.
        assert_eq!(
            fallback_text(
                "1.2.840.10008.1.2.4.110",
                "syntaxe de transfert 1.2.840.10008.1.2.4.110"
            ),
            "Décodé par le serveur : JPEG XL Lossless (1.2.840.10008.1.2.4.110) — \
             pas de décodeur local"
        );
        set_lang(Lang::En);
        assert_eq!(
            Fallback {
                syntax: "1.2.840.10008.1.2.4.110".into(),
                reason: String::new(),
            }
            .text(),
            "Decoded by the server: JPEG XL Lossless (1.2.840.10008.1.2.4.110) — \
             no local decoder"
        );
    }

    #[test]
    fn fallback_text_of_an_unknown_uid() {
        set_lang(Lang::Fr);
        assert_eq!(
            fallback_text("1.2.3.4", "syntaxe de transfert 1.2.3.4"),
            "Décodé par le serveur : 1.2.3.4 — pas de décodeur local"
        );
    }

    #[test]
    fn refusal_text_names_syntax_and_status() {
        set_lang(Lang::Fr);
        assert_eq!(
            refusal_text("1.2.840.10008.1.2.4.110", "", 406),
            "JPEG XL Lossless (1.2.840.10008.1.2.4.110) : pas de décodeur local, \
             et le serveur refuse de transcoder (HTTP 406)"
        );
        assert_eq!(
            refusal_text(ts::HTJ2K, "HTJ2K: mixed HT and Part 1 code-blocks", 500),
            "High-Throughput JPEG 2000 Image Compression (1.2.840.10008.1.2.4.203) : \
             pas de décodeur local pour cette variante : HTJ2K: mixed HT and Part 1 \
             code-blocks, et le serveur refuse de transcoder (HTTP 500)"
        );
        assert_eq!(
            transcoded_failure_text("1.2.3.4", "server answered 503: busy"),
            "1.2.3.4, transcodé par le serveur : server answered 503: busy"
        );
        set_lang(Lang::En);
        assert_eq!(
            refusal_text("1.2.3.4", "", 501),
            "1.2.3.4: no local decoder, and the server refuses to transcode (HTTP 501)"
        );
    }
}
