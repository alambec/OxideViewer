//! Files saved to the user's computer: the segmentation (SEG) and its
//! characterizations (SR), a slide's annotations (ANN) and theirs, or the
//! key images (one KOS per title), as DICOM files, one `.dcm` each.

/// A file to save: its name, MIME type and contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadFile {
    pub name: String,
    pub mime: &'static str,
    pub data: Vec<u8>,
}

/// `name` made safe as a file name on every system: letters (accents
/// kept), digits, `-` and `_`; other characters become `_`, runs of them
/// one; at most 60 characters; `fallback` when nothing is left.
pub fn file_stem(name: &str, fallback: &str) -> String {
    let mut stem = String::new();
    for c in name.trim().chars() {
        let c = if c.is_alphanumeric() || c == '-' || c == '_' {
            c
        } else {
            '_'
        };
        if !(c == '_' && stem.ends_with('_')) {
            stem.push(c);
        }
    }
    let stem: String = stem.trim_matches('_').chars().take(60).collect();
    let stem = stem.trim_end_matches('_');
    if stem.is_empty() {
        fallback.to_owned()
    } else {
        stem.to_owned()
    }
}

/// What the download button saves: `SEG_<name>.dcm` (when given) and
/// `SR_<name>.dcm` (when given), each its own file.
pub fn segmentation_download(
    name: &str,
    seg: Option<Vec<u8>>,
    report: Option<Vec<u8>>,
) -> Vec<DownloadFile> {
    let stem = file_stem(name, "segmentation");
    let file = |prefix: &str, data| DownloadFile {
        name: format!("{prefix}_{stem}.dcm"),
        mime: "application/dicom",
        data,
    };
    seg.map(|data| file("SEG", data))
        .into_iter()
        .chain(report.map(|data| file("SR", data)))
        .collect()
}

/// What the download button of a slide saves: `ANN_<name>.dcm` and, when
/// given, `SR_<name>.dcm`.
pub fn annotation_download(name: &str, ann: Vec<u8>, report: Option<Vec<u8>>) -> Vec<DownloadFile> {
    let stem = file_stem(name, "annotations");
    let file = |prefix: &str, data| DownloadFile {
        name: format!("{prefix}_{stem}.dcm"),
        mime: "application/dicom",
        data,
    };
    std::iter::once(file("ANN", ann))
        .chain(report.map(|data| file("SR", data)))
        .collect()
}

/// One KO series to save: its study's tag (its date) and its documents
/// (title meaning, Part 10 file).
pub type KeySeriesFiles = (String, Vec<(String, Vec<u8>)>);

/// What « Télécharger » of the key images saves: one `KO_<n>_<title>.dcm`
/// per document (`series`: one KO series per study, each with the tag of its
/// study and its documents — the English meaning of each title and its
/// Part 10 file, in instance order), numbered from 1 across the series.
/// With several studies (BF-06), each name carries its study's tag (its
/// date): `KO_<date>_<n>_<title>.dcm`; with one, none (names unchanged).
pub fn key_object_download(series: Vec<KeySeriesFiles>) -> Vec<DownloadFile> {
    let tagged = series.len() > 1;
    series
        .into_iter()
        .flat_map(|(tag, documents)| {
            let tag = tagged.then(|| file_stem(&tag, "examen"));
            documents.into_iter().map(move |d| (tag.clone(), d))
        })
        .zip(1..)
        .map(|((tag, (title, data)), n)| DownloadFile {
            name: match tag {
                Some(tag) => format!("KO_{tag}_{n}_{}.dcm", file_stem(&title, "images_cles")),
                None => format!("KO_{n}_{}.dcm", file_stem(&title, "images_cles")),
            },
            mime: "application/dicom",
            data,
        })
        .collect()
}

/// What became of saved files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    /// Downloaded by the browser.
    Downloaded,
    /// Handed to the native host's share sheet, and shared.
    Shared,
    /// The share sheet was closed without sharing: nothing to say.
    NotShared,
}

/// The one way out for every file the viewer produces (DICOM, PNG, CSV…): downloaded by the
/// browser, or shared by the native host when it offers sharing (iPad app).
pub async fn save(files: Vec<DownloadFile>) -> Result<Saved, String> {
    let host_shares =
        crate::host::browser::current().is_some_and(|host| host.has(crate::host::Feature::Share));
    if host_shares {
        return share(files).await;
    }
    download_links(&files).map(|()| Saved::Downloaded)
}

/// Hands `files` to the native host's share sheet: `shareBegin`, chunks of base64 in order
/// (`shareChunk`), then `shareEnd`, which answers once the sheet is closed. On any error the
/// transfer is cancelled (`shareCancel`) and the host's message given.
async fn share(files: Vec<DownloadFile>) -> Result<Saved, String> {
    use base64::Engine;
    use serde_json::{Value, json};

    use crate::host::browser::call;
    use crate::host::{CHUNK_BYTES, HostCallError, chunk_ranges};

    let message = |e: HostCallError| {
        if e.message.is_empty() {
            e.code
        } else {
            e.message
        }
    };
    let listed: Vec<Value> = files
        .iter()
        .map(|f| json!({ "name": f.name, "mime": f.mime, "size": f.data.len() }))
        .collect();
    let begin = call("shareBegin", json!({ "files": listed }))
        .await
        .map_err(message)?;
    let transfer = begin
        .get("transfer")
        .and_then(Value::as_str)
        .ok_or("partage refusé par l'application")?
        .to_owned();
    let sent = async {
        for (index, file) in files.iter().enumerate() {
            for range in chunk_ranges(file.data.len(), CHUNK_BYTES) {
                let data = base64::engine::general_purpose::STANDARD.encode(&file.data[range.clone()]);
                call(
                    "shareChunk",
                    json!({ "transfer": transfer, "file": index, "offset": range.start, "data": data }),
                )
                .await?;
            }
        }
        call("shareEnd", json!({ "transfer": transfer })).await
    }
    .await;
    match sent {
        Ok(end) if end.get("completed").and_then(Value::as_bool) == Some(true) => Ok(Saved::Shared),
        Ok(_) => Ok(Saved::NotShared),
        Err(e) => {
            let _ = call("shareCancel", json!({ "transfer": transfer })).await;
            Err(message(e))
        }
    }
}

/// Saves each of `files` through a temporary link to a `Blob` URL,
/// released a minute later (the browser reads it after the click
/// returns). The links are clicked 300 ms apart: browsers may drop all
/// but one of several downloads started at once.
/// Type and bytes of a `data:` URL (`data:<type>[;…][;base64],<data>`): base64 decoded,
/// percent-encoding undone otherwise. `None` for anything else.
pub fn data_url_bytes(url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine;
    let (header, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = header.split(';').next().unwrap_or_default().to_owned();
    let bytes = if header.split(';').any(|p| p == "base64") {
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()?
    } else {
        percent_decode(data)?
    };
    Some((mime, bytes))
}

fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

#[cfg(target_arch = "wasm32")]
fn download_links(files: &[DownloadFile]) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    let fail = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("pas de fenêtre")?;
    let document = window.document().ok_or("pas de document")?;
    for (i, file) in files.iter().enumerate() {
        let bytes = js_sys::Uint8Array::from(file.data.as_slice());
        let options = web_sys::BlobPropertyBag::new();
        options.set_type(file.mime);
        let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(
            &js_sys::Array::of1(&bytes),
            &options,
        )
        .map_err(fail)?;
        let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(fail)?;
        let link: web_sys::HtmlAnchorElement = document
            .create_element("a")
            .map_err(fail)?
            .dyn_into()
            .map_err(|_| "pas de lien".to_owned())?;
        link.set_href(&url);
        link.set_download(&file.name);
        if i == 0 {
            link.click();
        } else {
            let click = Closure::once_into_js(move || link.click());
            window
                .set_timeout_with_callback_and_timeout_and_arguments_0(
                    click.unchecked_ref(),
                    300 * i as i32,
                )
                .map_err(fail)?;
        }
        let release = Closure::once_into_js(move || {
            let _ = web_sys::Url::revoke_object_url(&url);
        });
        window
            .set_timeout_with_callback_and_timeout_and_arguments_0(release.unchecked_ref(), 60_000)
            .map_err(fail)?;
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn download_links(_files: &[DownloadFile]) -> Result<(), String> {
    Err("téléchargement disponible dans le navigateur seulement".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_stems_keep_letters_and_digits() {
        assert_eq!(
            file_stem("Segmentation 1", "segmentation"),
            "Segmentation_1"
        );
        assert_eq!(file_stem("  Poumon / gauche: v2 ", "x"), "Poumon_gauche_v2");
        assert_eq!(file_stem("Sphère 1000 HU", "x"), "Sphère_1000_HU");
        assert_eq!(file_stem("///", "segmentation"), "segmentation");
        assert_eq!(file_stem("", "segmentation"), "segmentation");
        assert_eq!(file_stem(&"a".repeat(100), "x").len(), 60);
        assert_eq!(
            file_stem(&format!("{} b", "a".repeat(59)), "x"),
            "a".repeat(59)
        );
    }

    #[test]
    fn a_seg_alone_is_one_dicom_file() {
        let files = segmentation_download("Seg 1", Some(vec![1, 2, 3]), None);
        assert_eq!(
            files,
            vec![DownloadFile {
                name: "SEG_Seg_1.dcm".into(),
                mime: "application/dicom",
                data: vec![1, 2, 3],
            }]
        );
    }

    #[test]
    fn a_seg_and_its_report_are_two_dicom_files() {
        let files = segmentation_download("Seg 1", Some(vec![1; 10]), Some(vec![2; 5]));
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["SEG_Seg_1.dcm", "SR_Seg_1.dcm"]);
        assert!(files.iter().all(|f| f.mime == "application/dicom"));
        assert_eq!(files[0].data, vec![1; 10]);
        assert_eq!(files[1].data, vec![2; 5]);
    }

    #[test]
    fn a_report_alone_is_one_dicom_file_and_nothing_is_empty() {
        let files = segmentation_download("S", None, Some(vec![9]));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "SR_S.dcm");
        assert!(segmentation_download("S", None, None).is_empty());
    }

    #[test]
    fn a_slide_saves_its_ann_and_its_report() {
        let files = annotation_download("Pathologie test", vec![1], Some(vec![2]));
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["ANN_Pathologie_test.dcm", "SR_Pathologie_test.dcm"]);
        assert!(files.iter().all(|f| f.mime == "application/dicom"));
        let alone = annotation_download("", vec![1], None);
        assert_eq!(alone.len(), 1);
        assert_eq!(alone[0].name, "ANN_annotations.dcm");
    }

    #[test]
    fn key_objects_are_one_file_per_title() {
        let files = key_object_download(vec![(
            "20261030".into(),
            vec![
                ("Of Interest".into(), vec![1]),
                ("For Teaching".into(), vec![2]),
            ],
        )]);
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["KO_1_Of_Interest.dcm", "KO_2_For_Teaching.dcm"]);
        assert!(files.iter().all(|f| f.mime == "application/dicom"));
        assert_eq!(files[1].data, vec![2]);
        assert!(key_object_download(Vec::new()).is_empty());
    }

    #[test]
    fn key_objects_of_several_studies_carry_their_date() {
        let files = key_object_download(vec![
            ("20261030".into(), vec![("Of Interest".into(), vec![1])]),
            (
                "20251030".into(),
                vec![
                    ("Of Interest".into(), vec![2]),
                    ("For Teaching".into(), vec![3]),
                ],
            ),
        ]);
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "KO_20261030_1_Of_Interest.dcm",
                "KO_20251030_2_Of_Interest.dcm",
                "KO_20251030_3_For_Teaching.dcm"
            ]
        );
    }

    #[test]
    fn data_url_bytes_reads_base64_png() {
        let (mime, bytes) = data_url_bytes("data:image/png;base64,iVBORw0KGgo=").unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    }

    #[test]
    fn data_url_bytes_reads_percent_encoded_csv() {
        let (mime, bytes) =
            data_url_bytes("data:text/csv;charset=utf-8,a%2Cb%0A%C3%A9t%C3%A9,2").unwrap();
        assert_eq!(mime, "text/csv");
        assert_eq!(String::from_utf8(bytes).unwrap(), "a,b\nété,2");
    }

    #[test]
    fn data_url_bytes_rejects_other_schemes() {
        assert_eq!(data_url_bytes("blob:http://x/1"), None);
        assert_eq!(data_url_bytes("https://x/a.png"), None);
        assert_eq!(data_url_bytes("data:image/png;base64"), None);
        assert_eq!(data_url_bytes("data:image/png;base64,***"), None);
        assert_eq!(data_url_bytes("data:text/plain,%G0"), None);
    }
}
