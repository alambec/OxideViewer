# OxideViewer

[![Demo](https://img.shields.io/badge/demo-demo.oxideviewer.com-2ea44f)](https://demo.oxideviewer.com)
[![License: AGPL-3.0 or commercial](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20commercial-blue)](#license)
[![Rust 1.92+](https://img.shields.io/badge/rust-1.92%2B-orange?logo=rust)](https://www.rust-lang.org)
[![WebAssembly](https://img.shields.io/badge/WebAssembly-wasm32-654ff0?logo=webassembly&logoColor=white)](https://webassembly.org)
[![Leptos 0.8](https://img.shields.io/badge/Leptos-0.8-ef3939)](https://leptos.dev)
[![Docker image](https://img.shields.io/badge/ghcr.io-alambec%2Foxideviewer-2496ed?logo=docker&logoColor=white)](https://github.com/alambec/OxideViewer/pkgs/container/oxideviewer)
[![DICOMweb](https://img.shields.io/badge/DICOMweb-QIDO%20%7C%20WADO%20%7C%20STOW-informational)](https://www.dicomstandard.org/using/dicomweb)

A web DICOM viewer written in Rust and compiled to WebAssembly. It covers the main features of [OHIF](https://ohif.org/) (DICOMweb study list, fast navigation, measurements, segmentation) and adds comparison with prior studies, PET fusion, radiotherapy (structures, dose, plans), 3D rendering, pathology slides, encapsulated documents, video, ECG and audio. Everything the user produces (measurements, segmentations, key images, zones, questionnaires) goes back to the PACS as standard DICOM objects over STOW-RS.

> Research software, not certified as a medical device: do not use it for diagnosis.

**Demo**: [demo.oxideviewer.com](https://demo.oxideviewer.com), read only, on the public studies of the NCI Imaging Data Commons.

[![MPR + 3D layout of a lung CT with its RT structures](docs/images/rtstruct-mpr-3d.webp)](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.7014.4598.238478060677653494401819620444)

<sub>“MPR + 3D” on a lung CT ([LCTSC](https://doi.org/10.7937/K9/TCIA.2017.3r3fvz08), CC BY 3.0): the RT structures cut in the three planes and drawn as surfaces in the 3D, linked by the crosshair. Screenshots taken on the demo, with public studies of the NCI Imaging Data Commons. [Open this study on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.7014.4598.238478060677653494401819620444).</sub>

**Contents**: [Features](#features) · [Limitations](#main-limitations) · [Try it](#try-it-with-docker) · [Replacing OHIF](#replacing-ohif) · [License](#license)

---

## Features

### Data access

| Feature | Details |
|---|---|
| Study list | QIDO-RS search by name, patient ID, dates, modalities, description, accession number; sorting, paging, expandable series, keyboard friendly. |
| Direct opening | `/viewer?StudyInstanceUIDs=…`, OHIF-compatible URL; a comma-separated list opens several studies of the same patient side by side. |
| Local decoding | Native, RLE, 8-bit and lossless JPEG, 12-bit JPEG, JPEG-LS, JPEG 2000, HTJ2K, decoded in Web Workers; falls back on server transcoding for other syntaxes, said in the cell. |
| Colour | RGB, YBR (full, 4:2:2, partial), PALETTE COLOR (8 and 16 bits, segmented), cine ultrasound. |
| Loading | Slices around the displayed image first, active cell before the others; parallel requests tuned for HTTP/2; 1 GiB cache. |
| Authentication | OpenID Connect (Authorization Code + PKCE), launch from a portal with a `launchToken` (SMART App Launch style), or a static token. |

[![Study list](docs/images/study-list.webp)](https://demo.oxideviewer.com)

<sub>The study list on the Imaging Data Commons proxy. [Open the demo](https://demo.oxideviewer.com).</sub>

### 2D viewing

- WebGL2 rendering, windowing in the shader; W/L, zoom, pan, rotation, flips, inversion, cine, PNG capture.
- Corner texts, orientation markers, scale bar.
- Layouts from 1 × 1 to 3 × 3, thumbnails and series drag and drop.
- **Synchronisation** of slices and window between cells; **reference lines** between series of the same frame of reference.
- DICOM **tag browser**.
- **Presentation states (PR)**, read only: window, shutter, displayed area, rotation, graphics, texts, overlays and pseudo-colour, applied on demand.
- Localizer images (LOCALIZER) kept apart from a reformatted series.
- Touch gestures on tablets (one finger = tool, two fingers = zoom and pan or scrolling).

### Comparison with prior studies

- **Several studies of one patient** in the same viewer, up to four: from the URL (`StudyInstanceUIDs=current,prior`) or from the “Prior studies” panel, which searches the PACS by patient ID and opens a study beside the current one.
- **Patient identity checked first**: a study whose patient ID or issuer differs is never opened, and the identity is checked again on the images as they load; the same ID under another name opens with a permanent warning.
- Each cell shows its study (“Current”, “Prior · date”) with a colour per study; the series panel is grouped by study.
- **Compare**: the active series side by side with the matching series of the prior (same modality and orientation, then closest description, slice thickness and series number).
- **Slice synchronisation**: automatic when both studies share a frame of reference; otherwise “Sync here” (`L`) links the cells at the slices shown and keeps that offset, displayed in both cells and adjustable with Shift + wheel. The crosshair and reference lines never cross frames of reference.
- Measurements, segmentations, reports, key images and drafts are **stored in the study of their source series**: one measurement report per study, never a prior's object filed in the current exam.

### Reconstructions and 3D

- Axial, coronal and sagittal **MPR** with a synchronised crosshair; segmentations, RT structures, PET and dose shown in the planes.
- **Oblique planes**: the three planes turned together with the crosshair's handles (15° steps with Shift, `[` / `]` by 5°), a reduced-resolution preview while dragging, `R` to go back.
- **MIP, MinIP and mean slabs** of adjustable thickness, on native stacks and MPR planes (oblique ones too); the PET is projected with them, reference lines show the slab's bounds.
- **3D volume rendering** of CT and MR: presets (bone, skin, soft tissue, angio, lung, MIP, MinIP, DRR for CT; four MR presets), rotation, standard views, cropping, “MPR + 3D” layout linked by the crosshair, with the three planes outlined in the 3D. [Example on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.4219.6651.229831639145582819625933573635).
- In 3D: fused PET (MIP or volume), surfaces of segments and RT structures, dose isosurfaces, RT plan beams and **beam's-eye view** (perspective from the source, field and graticule, with DRR).

[![3D bone rendering of a whole-body CT with the fused PET as a MIP](docs/images/3d-pet.webp)](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.4219.6651.229831639145582819625933573635)

<sub>Whole-body CT in the “Bone” preset with its FDG PET fused as a MIP ([FDG-PET-CT-Lesions](https://doi.org/10.7937/gkr0-xv29), CC BY 4.0), both volumes reduced to fit the GPU, said in the cell. [Open this study on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.4219.6651.229831639145582819625933573635).</sub>

### Measurements

- Length, polyline, angle, **Cobb angle**, ellipse, rectangle, **polygon and freehand ROIs** (area, mean, standard deviation, min, max), probe, annotated arrow; editing handles.
- ROIs also give the **SUV** of a fused PET and the **dose** of an overlaid RT Dose.
- Measurements on **MPR planes**, oblique ones included, kept in patient space: shown on any coplanar image, a jump reopens the MPR in its orientation.
- “Measurements” tab: jump to the slice, rename, delete, CSV export.
- Stored on the PACS as a **DICOM SR (TID 1500)** and loaded back: every kind of measurement, MPR planes (SCOORD3D), PET and dose statistics with their source images; checked with highdicom. Cobb angles and freehand ROIs from cornerstone are read as well.

### Key images

- `K` or the toolbar star marks the image shown under a title of the standard list (“Of Interest”, “For Teaching”, “For Referring Provider”…); a star in the cell's corner says it is marked.
- “Key images” section at the top of the “Measurements” tab: title, description, jump to each image (with the presentation state it was marked with), change of title, removal.
- Stored as **DICOM Key Object Selection** documents (one per title) over STOW-RS and loaded back from their KO series; checked with highdicom and dciodvfy. Unsaved key images are kept in the local draft.

### Segmentation

- Brush, eraser, threshold brush, scissors, fill, freehand contour, **interpolation between slices**, undo and redo.
- Named, coloured segments that can be hidden and locked; several overlaid layers on one series; painting in MPR planes.
- **Automatic measurements per segment**: volume, diameters, density.
- Export as **DICOM SEG** (BINARY) over STOW-RS or as a file; reads BINARY, multi-label and FRACTIONAL SEGs (probability maps shown as heatmaps). [Example on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.2.840.113654.2.55.19724172053671692532719125746870801108).
- **Refine an existing SEG** (from an AI model or another tool) in an editable copy: per-segment comparison with the source (added and removed volume, Dice), islands, holes, margin in millimetres and smoothing; exported as a new SEG that keeps laterality, anatomic region and tracking UIDs and says honestly `AUTOMATIC` or `SEMIAUTOMATIC`.
- **Local draft**: unsaved work is kept in the browser (IndexedDB) and offered again when the study is reopened; an alert before closing the tab.

[![nnU-Net segmentation loaded on a CT in MPR](docs/images/segmentation.webp)](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.2.840.113654.2.55.19724172053671692532719125746870801108)

<sub>A DICOM SEG of four organs ([nnU-Net annotations](https://doi.org/10.5281/zenodo.7473970) of [NLST](https://doi.org/10.7937/TCIA.HMQ8-J677), CC BY 4.0) loaded on its CT and shown in the three MPR planes. [Open this study on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.2.840.113654.2.55.19724172053671692532719125746870801108).</sub>

### Questionnaires and workflows

- Per-segment questionnaire in the format of the OHIF PARADIM extension (`characteristicOptionsList`): conditional questions, the main answer names and colours the segment.
- Several workflows, configured in `config.json` or imported; “Complete” sends the SEG and a **linked SR** (TID 1500 / 1411), which loads back; a “no segment” SR confirms a series without lesion.
- **Lung-RADS v2022**: a category proposed per nodule from the answers and measurements; the reader's choice wins.
- No-code **workflow editor** (`workflow-builder.html`): questions, conditions, SNOMED CT or RadLex codes (offline DICOM catalogue, FHIR server or BioPortal), trial run and JSON export.

### Nuclear medicine

- **PET fusion** on the CT or MR of the same frame of reference, body-weight SUV (QIBA) computed from the metadata, never guessed; adjustable colour scale, window and opacity; SUV in the probe and ROIs. [Example on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.58119007982862106779559462322654800921).

[![PSMA PET fused on its CT in MPR](docs/images/pet-ct-fusion.webp)](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.58119007982862106779559462322654800921)

<sub>PSMA PET fused on its CT in the three planes, SUVbw read from the metadata ([PSMA-PET-CT-Lesions](https://doi.org/10.7937/r7ep-3x37), CC BY 4.0). [Open this study on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.58119007982862106779559462322654800921).</sub>

### Radiotherapy (read only)

- **RT Structure Set**: contours overlaid on their series, in native slices and MPR; hover or click a contour to name it; show or hide each structure or all of them at once. [Example on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.6834.5010.166709019739254069798374106742), [with MPR + 3D](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.7014.4598.238478060677653494401819620444).
- **RT Dose**: dose wash or labelled isodose lines, reference dose read from the RT Plan, adjustable levels and window; dose error maps (Dose Type ERROR) with a diverging table. [Example on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.673631778172846458234630282983173065).
- **Dose-volume histograms**: those of the file and those computed on the structures, dose per structure, dose objectives, CSV export.
- **RT Plan**: beams, metersets in the plan's own unit (monitor units, or minutes for a Gamma Knife), isocentres (target on the image), beam axes in 2D, jaws ∩ MLC fields and arcs in 3D. [Example on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.673631778172846458234630282983173065).

[![Gamma Knife dose wash on a brain MR with the target contour](docs/images/rtdose.webp)](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.673631778172846458234630282983173065)

<sub>Gamma Knife dose over a T2 MR, reference dose read from the plan, target and skull contours from the structure set ([Vestibular-Schwannoma-SEG](https://doi.org/10.7937/TCIA.9YTJ-5Q73), CC BY 4.0). [Open this study on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.673631778172846458234630282983173065).</sub>

[![Isocentres of a Gamma Knife plan targeted on the MR, over the isodoses of its dose](docs/images/rtplan.webp)](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.673631778172846458234630282983173065)

<sub>Gamma Knife plan “Plan1” (16 shots, [Vestibular-Schwannoma-SEG](https://doi.org/10.7937/TCIA.9YTJ-5Q73), CC BY 4.0): the “Plan” tab lists its beams and isocentres; the target button of ISO 8 brings the MR to the slice holding it, where the isocentres are marked and the beam axes projected, over the labelled isodoses of the plan's dose. [Open this study on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=1.3.6.1.4.1.14519.5.2.1.673631778172846458234630282983173065).</sub>

### Digital pathology

- **Whole slides (SM)**: tile pyramid, zoom at the pointer, only visible tiles loaded. [Example on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=2.25.147491078891690248552488589436202370211).
- Vector zones (contour, brush, eraser), measurements in µm or mm, stored as **DICOM ANN** with a linked questionnaire SR.

[![Whole slide of an H&E frozen section](docs/images/slide.webp)](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=2.25.147491078891690248552488589436202370211)

<sub>H&E frozen section, whole slide pyramid loaded tile by tile ([TCGA-LGG](https://doi.org/10.5281/zenodo.12689948), CC BY 3.0). [Open this study on the demo](https://demo.oxideviewer.com/viewer?StudyInstanceUIDs=2.25.147491078891690248552488589436202370211).</sub>

### Reports and documents

- **Any SR** (other than TID 1500) shown as a readable document: headings, fields, outline, raw tree, links to the cited images, regions and segments.
- **Encapsulated documents** (DOC): PDFs drawn page by page in a worker (no plugin, nothing in the PDF is run), CDAs shown as text, download available.

### Video, ECG and audio (read only)

- **Video**: encapsulated MPEG-2, H.264 and HEVC (raw streams, MPEG-2 TS or MP4) fetched whole, never transcoded by the server, and played in their own cell: play, pause, exact frame by frame stepping, seeking, speed, loop. H.264 and HEVC are decoded by the browser (WebCodecs; HEVC where the browser supports it), MPEG-2 by a pure Rust software decoder in a worker. The video of a series that also holds endoscopy pictures is shown apart.
- **ECG**: 12 leads on millimetre paper (3 × 4 + 1, 6 × 2, 12 × 1 or a single lead; 25/50 mm/s, 5/10/20 mm/mV) with the calibration pulse, median beat, the device's measurements and statements, calipers for intervals, rate and amplitude, CSV export; other waveforms (haemodynamic…) as stacked channels.
- **Audio**: Basic Voice (μ-law, A-law) and General Audio played with their waveform, seeking, volume, WAV download.
- Decoding checked sample by sample against pydicom and frame by frame against ffmpeg.

### Interface and deployment

- Interface in English, French and German.
- Non-root nginx Docker image configured by environment variables, which also runs under an arbitrary user ID (OpenShift); static demo on GitHub Pages ([demo.oxideviewer.com](https://demo.oxideviewer.com)) over the public proxy of the NCI Imaging Data Commons.
- `?debug=1` shows draw, latency and decoding times.

## Main limitations

- One data source at a time; up to four studies, of the same patient only; no registration between studies (the synchronisation offset is a translation set by the reader).
- No opening of local files, no hanging protocols.
- Radiotherapy and PR read only; fusion only within a shared frame of reference (no registration).
- No measurements or painting in 3D; no mesh export.
- Video read only, without its sound track; HEVC only where the browser decodes it.
- No phone layout (touch gestures are supported).

## Try it with Docker

The application is published as the public image [`ghcr.io/alambec/oxideviewer`](https://github.com/alambec/OxideViewer/pkgs/container/oxideviewer) (one tag per release, plus `latest`; linux/amd64, add `--platform linux/amd64` on an ARM machine): nginx serving the release build and proxying `/dicom-web/` to a DICOMweb server, so the browser only talks to the application (no CORS to set up on the PACS).

**On public data**, the read-only DICOMweb proxy of the NCI Imaging Data Commons (nothing to install, stores fail there):

```sh
docker run --rm -p 8081:8080 \
  -e OXIDEVIEWER_DATASOURCE_NAME="Imaging Data Commons" \
  -e OXIDEVIEWER_DICOMWEB_UPSTREAM=https://proxy.imaging.datacommons.cancer.gov/current/viewer-only-no-downloads-see-tinyurl-dot-com-slash-3j3d9jyp/dicomWeb/ \
  ghcr.io/alambec/oxideviewer
```

Then open http://localhost:8081.

**On your DICOMweb server** (Orthanc, dcm4chee…), its root with a trailing `/`:

```sh
docker run -d -p 8081:8080 \
  -e OXIDEVIEWER_DICOMWEB_UPSTREAM=https://pacs.example/dicom-web/ \
  -e OXIDEVIEWER_DICOMWEB_VERIFY_TLS=true \
  ghcr.io/alambec/oxideviewer
```

`OXIDEVIEWER_DICOMWEB_VERIFY_TLS` checks the certificate of an HTTPS server; it is off by default, for self-signed ones (for an internal authority, mount its bundle on `/etc/ssl/certs/ca-certificates.crt`). For a PACS on the same machine, add `--add-host=host.docker.internal:host-gateway` and use `http://host.docker.internal:<port>/dicom-web/`.

**With an Orthanc PACS of its own**, on this machine only and without authentication; save as `compose.yaml`, then `docker compose up -d`:

```yaml
services:
  viewer:
    image: ghcr.io/alambec/oxideviewer
    ports: ["127.0.0.1:8081:8080"]
    environment:
      OXIDEVIEWER_DATASOURCE_NAME: Orthanc
      OXIDEVIEWER_DICOMWEB_UPSTREAM: http://orthanc:8042/dicom-web/
  orthanc:
    image: orthancteam/orthanc:26.9.1
    ports: ["127.0.0.1:8042:8042"]
    environment:
      DICOM_WEB_PLUGIN_ENABLED: "true"
      ORTHANC__AUTHENTICATION_ENABLED: "false"
    volumes: ["orthanc-db:/var/lib/orthanc/db"]
volumes:
  orthanc-db:
```

Upload DICOM files in Orthanc at http://localhost:8042, then open http://localhost:8081. To stop: `docker compose down` (add `-v` to delete the studies).

Every setting is an environment variable (`OXIDEVIEWER_OIDC_*`, `OXIDEVIEWER_INSTITUTION`, `OXIDEVIEWER_ALLOW_DOWNLOAD`…) or a `config.json` mounted on `/etc/oxideviewer/config.json`: they are listed at the top of [`40-oxideviewer-config.sh`](deploy/docker/40-oxideviewer-config.sh), and the Content-Security-Policy ones in [`16-oxideviewer-csp.envsh`](deploy/docker/16-oxideviewer-csp.envsh).

## Replacing OHIF

OxideViewer is deployed like OHIF: static files plus a reverse proxy to the DICOMweb server. Nothing changes on the PACS, and the links that open OHIF at a study keep working.

**1. Serve the application.** Either run the image, pointed at the DICOMweb root OHIF already uses:

```sh
docker run -p 8080:8080 -e OXIDEVIEWER_DICOMWEB_UPSTREAM=https://pacs.example/dicom-web/ ghcr.io/alambec/oxideviewer
# the same image from the sources: docker build --target viewer -t oxideviewer .
```

or build the files and serve them from the nginx that served OHIF: `cd crates/viewer && trunk build --release` (add `--public-url /viewer-path/` when the application does not live at the root of its domain; the image always serves it at `/`), then serve `crates/viewer/dist` with every unknown path falling back to `index.html`, as for OHIF. The image's nginx configuration, security headers included, can serve as a model: [`default.conf.template`](deploy/nginx/default.conf.template); its variables: [Try it with Docker](#try-it-with-docker).

**2. Port the configuration.** OHIF's `app-config.js` becomes a `config.json` (plain JSON, no JavaScript):

| OHIF (`window.config`) | OxideViewer (`config.json`) |
|---|---|
| `dataSources[].configuration.qidoRoot`, `wadoRoot` | `dataSources[0].qidoRoot`, `wadoRoot` (relative to the application's origin or absolute) |
| STOW to `wadoRoot` | `stowRoot`, optional, `wadoRoot` by default |
| `wadoUriRoot` | not used (WADO-RS only) |
| a fixed `Authorization` header | `dataSources[0].authToken` |
| `oidc[0].authority`, `client_id`, `scope`, `redirect_uri`, `post_logout_redirect_uri` | `oidc.authority`, `clientId`, `scope`, `redirectUri`, `postLogoutRedirectUri` |
| `characteristicOptionsList` of the PARADIM extension | the same list, copied as is, or several named ones in `segmentationWorkflows` |
| modes, extensions, hanging protocols, hotkeys, white labelling | no equivalent |

Only the first data source is used. With OIDC, OxideViewer comes back to the application's origin followed by `/` (not OHIF's `/callback`): add that redirect URI to the client at the identity provider, or set `redirectUri`. With the image, the usual settings are environment variables (`OXIDEVIEWER_DICOMWEB_ROOT`, `OXIDEVIEWER_OIDC_*`, `OXIDEVIEWER_QUESTIONNAIRE_FILE`…) and the rest goes in a mounted `config.json`.

**3. Point the links at OxideViewer.** `/viewer?StudyInstanceUIDs=<uid>` is the same URL as OHIF's: a RIS, a portal or a worklist only has to change the host. Differences:

- a comma-separated list opens up to four studies, the first as the current exam; a study of another patient is refused;
- `SeriesInstanceUIDs`, `initialSeriesInstanceUID` and `hangingprotocolId` are ignored;
- OHIF's other routes (`/viewer/<data source>`, `/segmentation`, `/tmtv`, `/microscopy`) are unknown; a proxy in front of the application can send them to `/viewer`:

  ```nginx
  location ~ ^/(viewer/[^/]+|segmentation|tmtv|microscopy)$ {
      return 302 /viewer$is_args$args;
  }
  ```

If the DICOMweb roots are on another origin than the application, the PACS needs the same CORS headers as for OHIF, and when the image's `OXIDEVIEWER_CSP_CONNECT_SRC` restricts the origins the browser may call, it must include that one.

**4. What is already on the PACS.** Measurement SRs (TID 1500) written by OHIF load back, Cobb angles and freehand ROIs from cornerstone included, and so do BINARY, multi-label and FRACTIONAL SEGs. What OxideViewer writes is standard DICOM (SEG, TID 1500 SR, ANN, checked with highdicom), stored over STOW-RS on the same server.

Before switching, check the [main limitations](#main-limitations): one data source at a time, no hanging protocols, no local files.

## License

Copyright (C) 2026 Alambec Inc. Author: Yannick Lemaréchal.

OxideViewer is **dual-licensed**:

- **GNU Affero General Public License, version 3 only** (`AGPL-3.0-only`, text in [`LICENSE`](LICENSE)). In particular, anyone running a modified version accessible over a network must offer its complete source code to its users (section 13).
- **Commercial license**, sold by **Alambec Inc.** (contact@alambec.com) under a written agreement, for those who cannot or will not comply with the AGPL (integration into proprietary software, unpublished modifications…). See [`LICENSE-COMMERCIAL.md`](LICENSE-COMMERCIAL.md).

Third-party libraries keep their own licenses: their texts and copyright notices are in [`THIRD-PARTY-NOTICES.txt`](THIRD-PARTY-NOTICES.txt), served with the app and linked from its About dialog. Issues are welcome, pull requests are not accepted: see [`CONTRIBUTING.md`](CONTRIBUTING.md).
