//! Retrieval of a SEG instance: its DICOM Part 10 file, else — for servers
//! that refuse it, e.g. the IDC proxy beyond a size — its metadata and its
//! frames, with a message saying what the server withheld when both fail.
//! Decoded off the main thread (`decode_worker::decode_seg`), each step of
//! the load reported as a [`SegProgress`] for the loading bars.

use futures::{StreamExt, TryStreamExt};
use oxideviewer_core::seg::{
    DecodedSeg, SegError, SegGrid, SegMetadata, SegReference, seg_reference,
};
use oxideviewer_core::stack::ImageStack;
use oxideviewer_dicomweb::{DicomWebClient, DicomWebError};

use crate::decode_worker::{SegJob, decode_seg};
use crate::i18n::{tr, trf};
use crate::sr_documents::with_retries;

/// Frames asked for in one request when a SEG is read frame by frame.
const FRAMES_PER_REQUEST: usize = 64;
/// Frame requests in flight at once.
const FRAME_REQUESTS: usize = 4;

/// Step of a SEG load, for its loading bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegStep {
    /// Its file (or metadata) is downloaded.
    Download,
    /// The series it was drawn on is opened.
    Series,
    /// Its frames are downloaded one request after the other.
    Frames,
    /// Its frames are placed on the slices of the series.
    Decode,
    /// Its segments are added to the series.
    Show,
}

/// Where a SEG load is: its step and, when known, how far into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegProgress {
    pub step: SegStep,
    pub done: usize,
    pub total: usize,
}

impl SegProgress {
    /// A step whose length is not known.
    pub fn step(step: SegStep) -> SegProgress {
        SegProgress {
            step,
            done: 0,
            total: 0,
        }
    }

    /// Percent of the step done; `None` when its length is not known.
    pub fn percent(&self) -> Option<usize> {
        (self.total > 0).then(|| (self.done.min(self.total) * 100) / self.total)
    }

    /// What the bar says.
    pub fn label(&self) -> String {
        let step = tr(match self.step {
            SegStep::Download => "Téléchargement de la segmentation…",
            SegStep::Series => "Ouverture de la série segmentée…",
            SegStep::Frames => "Téléchargement des frames de la segmentation…",
            SegStep::Decode => "Lecture de la segmentation…",
            SegStep::Show => "Affichage de la segmentation…",
        });
        match self.percent() {
            Some(percent) => format!("{step} {percent} %"),
            None => step.to_owned(),
        }
    }
}

/// SEG series being loaded and the step of each load, for the loading bars
/// (series card and Segmentation panel).
#[derive(Debug, Clone, Copy)]
pub struct SegLoads(leptos::prelude::RwSignal<Vec<(String, SegProgress)>>);

impl SegLoads {
    pub fn new() -> SegLoads {
        SegLoads(leptos::prelude::RwSignal::new(Vec::new()))
    }

    /// Series `uid` is at `progress`.
    pub fn set(&self, uid: &str, progress: SegProgress) {
        use leptos::prelude::*;
        self.0
            .try_update(|loads| match loads.iter_mut().find(|(u, _)| u == uid) {
                Some((_, p)) => *p = progress,
                None => loads.push((uid.to_owned(), progress)),
            });
    }

    /// The load of series `uid` is over.
    pub fn clear(&self, uid: &str) {
        use leptos::prelude::*;
        self.0.try_update(|loads| loads.retain(|(u, _)| u != uid));
    }

    /// Where the load of series `uid` is, if it is loading (tracked).
    pub fn of(&self, uid: &str) -> Option<SegProgress> {
        use leptos::prelude::*;
        self.0
            .with(|loads| loads.iter().find(|(u, _)| u == uid).map(|(_, p)| *p))
    }

    /// Whether a segmentation is loading (tracked).
    pub fn any(&self) -> bool {
        use leptos::prelude::*;
        self.0.with(|loads| !loads.is_empty())
    }

    /// Every load in progress, oldest first (tracked).
    pub fn all(&self) -> Vec<(String, SegProgress)> {
        use leptos::prelude::*;
        self.0.get()
    }
}

impl Default for SegLoads {
    fn default() -> SegLoads {
        SegLoads::new()
    }
}

/// What the server gives of a SEG instance.
pub enum SegSource {
    Part10(Vec<u8>),
    /// Its metadata, its frames still to fetch; `refused`: why the Part 10
    /// file was not obtained, for the messages.
    Frames {
        seg: SegMetadata,
        refused: String,
    },
}

/// Instance `sop_uid` of series `series_uid`, as a SEG to decode.
pub struct SegInstance<'a> {
    pub client: &'a DicomWebClient,
    pub study_uid: &'a str,
    pub series_uid: &'a str,
    pub sop_uid: &'a str,
}

impl SegInstance<'_> {
    /// The Part 10 file, else the metadata if it describes every frame; the
    /// error is the message for the user.
    pub async fn fetch(&self) -> Result<SegSource, String> {
        let refused = match self
            .client
            .retrieve_instance(self.study_uid, self.series_uid, self.sop_uid)
            .await
        {
            Ok(bytes) => return Ok(SegSource::Part10(bytes)),
            Err(e) => brief(&e),
        };
        let metadata = self
            .client
            .instance_metadata_json(self.study_uid, self.series_uid, self.sop_uid)
            .await
            .map_err(|e| no_metadata(&refused, &brief(&e)))?;
        let seg = SegMetadata::from_json(&metadata).map_err(|e| unusable_metadata(&refused, &e))?;
        Ok(SegSource::Frames { seg, refused })
    }

    /// Decodes `source` on `stack` into layers of segments that do not
    /// overlap, fetching its frames when needed, off the main thread;
    /// `on_progress` follows the frames' download and decoding.
    pub async fn decode(
        &self,
        source: SegSource,
        stack: &ImageStack,
        on_progress: impl Fn(SegProgress) + Clone + 'static,
    ) -> Result<DecodedSeg, String> {
        let grid = SegGrid::of(stack).map_err(|e| e.to_string())?;
        let job = match source {
            SegSource::Part10(bytes) => SegJob::Part10 { bytes, grid },
            SegSource::Frames { seg, refused } => {
                let count = seg.frame_count();
                let frames = self
                    .frames(count, on_progress.clone())
                    .await
                    .map_err(|e| frames_failed(&refused, count, &brief(&e)))?;
                SegJob::Frames {
                    metadata: seg.json().clone(),
                    frames,
                    grid,
                }
            }
        };
        on_progress(SegProgress::step(SegStep::Decode));
        decode_seg(job, move |done, total| {
            on_progress(SegProgress {
                step: SegStep::Decode,
                done,
                total,
            })
        })
        .await
    }

    /// Frames `1..=count`, in order, in Explicit VR Little Endian;
    /// `on_progress` counts those received.
    async fn frames(
        &self,
        count: u32,
        on_progress: impl Fn(SegProgress),
    ) -> Result<Vec<Vec<u8>>, DicomWebError> {
        let numbers: Vec<u32> = (1..=count).collect();
        let total = numbers.len();
        let received = std::cell::Cell::new(0);
        on_progress(SegProgress {
            step: SegStep::Frames,
            done: 0,
            total,
        });
        let batches: Vec<Vec<Vec<u8>>> = futures::stream::iter(numbers.chunks(FRAMES_PER_REQUEST))
            .map(|batch| async move {
                let frames = with_retries(|| {
                    self.client.retrieve_frames(
                        self.study_uid,
                        self.series_uid,
                        self.sop_uid,
                        batch,
                    )
                })
                .await?;
                if frames.len() == batch.len() {
                    Ok(frames)
                } else {
                    Err(DicomWebError::Status {
                        status: 200,
                        body: format!("{} frame(s) reçue(s) sur {}", frames.len(), batch.len()),
                    })
                }
            })
            .buffered(FRAME_REQUESTS)
            .inspect_ok(|frames: &Vec<Vec<u8>>| {
                received.set(received.get() + frames.len());
                on_progress(SegProgress {
                    step: SegStep::Frames,
                    done: received.get(),
                    total,
                });
            })
            .try_collect()
            .await?;
        Ok(batches.into_iter().flatten().collect())
    }
}

impl SegSource {
    /// What the segmentation says about the images it was drawn on.
    pub fn reference(&self) -> Option<SegReference> {
        match self {
            SegSource::Part10(bytes) => seg_reference(bytes),
            SegSource::Frames { seg, .. } => Some(seg.reference()),
        }
    }

    /// Added to the message of a loaded segmentation: how it was read.
    pub fn note(&self) -> &'static str {
        match self {
            SegSource::Part10(_) => "",
            SegSource::Frames { .. } => {
                tr(" Lue frame par frame : le serveur ne fournit pas son fichier DICOM.")
            }
        }
    }
}

/// A request's failure in a few words. A browser hides the status of a
/// response without CORS headers (often the case of errors): only a network
/// error is then seen.
pub fn brief(e: &DicomWebError) -> String {
    match e {
        DicomWebError::Status { status, .. } => format!("HTTP {status}"),
        DicomWebError::Http(_) => tr("requête bloquée ou interrompue").to_owned(),
        other => other.to_string(),
    }
}

fn no_metadata(refused: &str, e: &str) -> String {
    trf(
        "Segmentation illisible : le serveur ne fournit ni son fichier DICOM ({cause}) ni ses métadonnées ({e}).",
        &[("cause", refused.to_owned()), ("e", e.to_owned())],
    )
}

fn unusable_metadata(refused: &str, e: &SegError) -> String {
    match e {
        SegError::UndescribedFrames { frames, described } => trf(
            "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et ses métadonnées ne disent pas quel segment ni quelle coupe porte chaque frame ({described} décrite(s) sur {frames}) ; certains serveurs les omettent pour les grosses segmentations.",
            &[
                ("cause", refused.to_owned()),
                ("described", described.to_string()),
                ("frames", frames.to_string()),
            ],
        ),
        other => trf(
            "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et ses métadonnées sont inutilisables ({e}).",
            &[("cause", refused.to_owned()), ("e", other.to_string())],
        ),
    }
}

fn frames_failed(refused: &str, frames: u32, e: &str) -> String {
    trf(
        "Segmentation illisible : le serveur ne fournit pas son fichier DICOM ({cause}), et la lecture de ses {frames} frames a échoué ({e}).",
        &[
            ("cause", refused.to_owned()),
            ("frames", frames.to_string()),
            ("e", e.to_owned()),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_gives_the_status_or_a_network_failure() {
        // The messages checked are the French source texts.
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        let status = DicomWebError::Status {
            status: 500,
            body: "<html>long page</html>".into(),
        };
        assert_eq!(brief(&status), "HTTP 500");
        let network = DicomWebError::Http("error sending request for url (https://…)".into());
        assert_eq!(brief(&network), "requête bloquée ou interrompue");
        assert_eq!(
            brief(&DicomWebError::MissingBoundary),
            DicomWebError::MissingBoundary.to_string()
        );
    }

    #[test]
    fn messages_say_what_the_server_withheld() {
        // The messages checked are the French source texts.
        crate::i18n::set_lang(crate::i18n::Lang::Fr);
        assert_eq!(
            no_metadata("HTTP 500", "HTTP 404"),
            "Segmentation illisible : le serveur ne fournit ni son fichier DICOM (HTTP 500) ni ses métadonnées (HTTP 404)."
        );
        let undescribed = unusable_metadata(
            "HTTP 500",
            &SegError::UndescribedFrames {
                frames: 3778,
                described: 0,
            },
        );
        assert!(undescribed.contains("(HTTP 500)"), "{undescribed}");
        assert!(
            undescribed.contains("0 décrite(s) sur 3778"),
            "{undescribed}"
        );
        let other = unusable_metadata("HTTP 500", &SegError::Unsupported("x".into()));
        assert!(
            other.contains("inutilisables (non pris en charge : x)"),
            "{other}"
        );
        assert_eq!(
            frames_failed("HTTP 500", 12, "HTTP 503"),
            "Segmentation illisible : le serveur ne fournit pas son fichier DICOM (HTTP 500), et la lecture de ses 12 frames a échoué (HTTP 503)."
        );
    }
}
