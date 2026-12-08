# Codec fixtures

One frame per file, as stored in the DICOM pixel data (encapsulated fragment for compressed syntaxes).

- `native.bin`: slice 33 of the `oxideviewer-seed` phantom (256 × 256, 16 bits allocated, 12 stored, unsigned, Explicit VR LE).
- `jpeg-lossless.bin` (`.4.57`), `jpeg-lossless-sv1.bin` (`.4.70`), `jpeg-extended.bin` (`.4.51`, 12-bit DCT), `j2k-lossless.bin` (`.4.90`), `j2k.bin` (`.4.91`), `jpeg-ls.bin` (`.4.80`): that slice transcoded by Orthanc 1.12 (DCMTK codecs) with `POST /instances/{id}/modify {"Transcode": …}`.
- `rle.bin`: that slice encoded with pydicom's RLE encoder (Orthanc's build has no RLE encoder).
- `signed-*.bin`: the same slice as signed 16-bit HU values (`stored − 1024`), native, RLE (pydicom), JPEG lossless SV1 and JPEG 2000 lossless (Orthanc).
- `rgb-native.bin`, `rgb-rle.bin`: a 32 × 16 RGB gradient (R = 8 x, G = 16 y, B = 200), native and RLE (pydicom).
- `rgb-jpeg-rgb.bin`: that gradient as JPEG Baseline with RGB components (Adobe APP14 transform 0, 4:4:4, quality 95), written by Pillow with `keep_rgb=True` — the form of many IDC slide tiles.
- `color-*.bin` / `color-*.rgb` (BF-01): the 128 × 128 colour chart of `oxideviewer-seed --with-color`
  (`tools/seed/src/color.rs`), one frame per case, and pydicom's rendering of it as interleaved 8-bit RGB
  (`.rgb`). Rebuilt by `scripts/color-fixtures.sh` (`scripts/highdicom/make_color_fixtures.py`):
  - native, from the seed: `ybr-full`, `ybr-full-422`, `ybr-partial-422` (pydicom does not convert
    YBR_PARTIAL: PS3.3 inverse formulas in numpy, 4:2:2 expanded as pydicom does), `palette-8` (256
    entries, one per word), `palette-16` (4096 entries of 16 bits, segmented: discrete, indirect, linear;
    rendered `(v + 128) // 257`), `palette-shifted` (8-bit table, First Mapped Value 100, 16-bit indices);
  - `jpeg-422` (`YBR_FULL_422`) and `jpeg-444` (`YBR_FULL`): the RGB chart as JPEG Baseline by Pillow,
    quality 95, 4:2:2 and 4:4:4;
  - `j2k-rct` (`YBR_RCT`, lossless) and `j2k-ict` (`YBR_ICT`, ratio 6): the RGB chart by OpenJPEG
    (pylibjpeg-openjpeg) with the component transform (COD MCT = 1);
  - `j2k-ybr-full` (`YBR_FULL`): the YBR_FULL chart by OpenJPEG without component transform (MCT = 0),
    as Orthanc writes a YBR_FULL image in JPEG 2000;
  - `rle-ybr-full`: the YBR_FULL chart by pydicom's RLE encoder.
- JPEG-LS, 12-bit JPEG and HTJ2K (BF-02): rebuilt by `scripts/codec-fixtures.sh`
  (`scripts/highdicom/make_codec_fixtures.py`) from slice 33 (`native.bin`, `signed-native.bin`)
  and the RGB gradient (`rgb-native.bin`); the script checks every lossless stream against its
  source with a decoder other than the encoder, and prints the differences below
  (`target/probe/codec-fixtures/summary.txt`). Encoders: DCMTK as built into the dev Orthanc
  1.13.0 (`orthancteam/orthanc:26.9.1`, `POST /instances/{id}/modify {"Transcode": …}`, default
  parameters), CharLS 2 through pyjpegls 1.5.1, libjpeg-turbo 3.1.3 (`cjpeg`, fedora:43) and
  OpenJPH 0.33.0 (`ojph_compress`). Oracles: pydicom 3.0.2 with pyjpegls 1.5.1 (CharLS), pylibjpeg-libjpeg
  2.5.0 and pylibjpeg-openjpeg 2.6.0 (OpenJPEG 2.5), and DCMTK or `djpeg -dct int` (the IJG
  integer IDCT) for the DCT streams. Compressed fixtures are the fragment as stored: a stream of
  odd length gets one trailing 0x00. `<name>.expected` is pydicom's decoding and `<name>.ijg`
  DCMTK's (transcoding to `.1.2.1` by Orthanc), both native little-endian samples of the frame.
  - `jpeg-ls.bin` (`.4.80`): rebuilt by the script, identical to the Orthanc 1.12 file.
  - `jpeg-ls-near.bin` (`.4.81`, NEAR 2, ILV 0, default thresholds): CharLS on 12 bits stored;
    byte for byte what DCMTK writes for the slice. `.expected` (CharLS) is at most 2 from
    `native.bin` (64 953 of 65 536 samples differ).
  - `jpeg-ls-near-fill.bin` (`.4.81`, NEAR 2, 64 × 64, 12 bits): DCMTK's stream of
    `jpeg-ls-near-fill-native.bin` (a ramp 1000 + 4 x + 2 y plus Gaussian noise σ 25, numpy
    `default_rng(0)`), which ends with `FF FF D9`: a fill byte `FF` before EOI (T.81 B.1.1.2,
    T.87), as in 23 of 48 DCMTK streams of noisy CT slices; codecsls 0.1.0 refuses it
    (« no end of image after the scan »). `.expected` (CharLS) is at most 2 from the source.
  - `signed-jpeg-ls.bin` (`.4.80`): CharLS on the 16-bit two's complement pattern of
    `signed-native.bin` (16 bits stored); pydicom (CharLS) decodes it to `signed-native.bin`.
  - `rgb-jpeg-ls-ilv0.bin`, `-ilv1`, `-ilv2` (`.4.80`): the gradient by CharLS in each
    interleave mode (planes, lines, samples); CharLS decodes each to `rgb-native.bin`.
  - `rgb-jpeg-ls-hp.bin` (`.4.80`): the HP1 colour transformation of HP/CharLS (R − G + 128,
    G, B − G + 128, modulo 256), encoded by CharLS in ILV 2, with the APP8 `mrfx` segment
    (transform 1) CharLS writes for it put after SOI (pyjpegls cannot ask for the transform);
    CharLS decodes it back to `rgb-native.bin`. A case the viewer refuses (server transcoding).
  - `seg-jpeg-ls.bin` (`.4.80`, 64 × 64, P = 8): CharLS on the 8-bit labelmap
    `seg-jpeg-ls-native.bin` (a disc of 1 of radius 20 at the centre, a square of 2, a square
    of 255 on the bottom edge), as a SEG would encapsulate a frame; CharLS decodes it back.
  - No JPEG-LS fixture with restart intervals (DRI): neither CharLS (pyjpegls), DCMTK nor
    Orthanc writes one, and only a candidate decoder's own encoder would. The core's test
    puts a DRI segment into `jpeg-ls.bin` and expects a refusal (server transcoding).
  - `jpeg-extended.bin` (`.4.51`, SOF1, P = 12, IJG quality 90): rebuilt by the script, identical
    to the Orthanc 1.12 file. DCMTK changes the representation: Rescale Intercept −2023 (stored =
    HU + 2023, the phantom stores HU + 1024), Lossy Image Compression Ratio 13.46. `.ijg`
    (DCMTK) equals `djpeg -dct int`, is at most 17 from `native.bin` + 999, and pylibjpeg-libjpeg
    (`.expected`) is within 1 of it (1 023 samples differ).
  - `jpeg-extended-restart.bin` (`.4.51`, P = 12): `cjpeg -precision 12 -quality 90 -restart 7B`
    on `native.pgm` (a restart interval of 7 MCUs, mid-row; intercept −1024 as the phantom).
    `.ijg` (DCMTK) equals `djpeg -dct int` and is at most 17 from `native.bin`; `.expected`
    within 1 of it (1 023 samples differ).
  - `signed-jpeg-extended.bin` (`.4.51`, P = 12): `cjpeg -precision 12 -quality 90` on the 12-bit
    two's complement pattern of `signed-native.bin` (air −1000 → 3096), for a pixel module of
    12 bits stored, signed. DCMTK cannot write it (it maps signed input to unsigned, intercept
    −2023, the stream of `jpeg-extended.bin`). `.ijg` (DCMTK, the raw 12-bit pattern) equals
    `djpeg -dct int`, and sign-extended is at most 15 from `signed-native.bin`; `.expected`
    (pydicom, sign-extended values) is within **3** of it on the pattern (1 920 samples differ):
    the jumps of the pattern at the body's edge widen the gap between the two IDCTs.
  - The core decodes the three 12-bit streams above (`codec/jpeg12.rs`, oxiarc-jpeg 0.4.2) to their
    `.ijg` bit for bit: its tests compare exactly against `.ijg`, within 1 (3 for the signed
    stream) against `.expected`, and within 17 (15 signed) against the source.
  - `jpeg-extended-8bit.bin` (`.4.51`, SOF1 at P = 8): DCMTK's 8-bit extended JPEG of
    `native.bin >> 4` (8 bits stored, IJG quality 90; DCMTK shifts it: stored = source − 1,
    Rescale Intercept 1). `.ijg` (DCMTK, 8-bit samples) is at most 14 from the source. For the
    8-bit path, which stays with `jpeg-decoder`.
  - `htj2k-lossless.bin` (`.4.201`, `-reversible true -prog_order LRCP`), `htj2k-lossless-rpcl.bin`
    (`.4.202`, `-prog_order RPCL -tlm_marker true`), `htj2k-tiles.bin` (`.4.201`,
    `-tile_size {100,100} -num_decomps 3 -block_size {32,32}`): OpenJPH on `native.pgm` (12 bits);
    `signed-htj2k-lossless.bin` (`.4.201`): OpenJPH on the raw signed 16-bit slice (`-signed true
    -bit_depth 16`); `rgb-htj2k-lossless.bin` (`.4.201`, `YBR_RCT`): the gradient with
    `-colour_trans true -num_decomps 2`. OpenJPEG decodes each to its source exactly.
  - `htj2k.bin` (`.4.203`, `-reversible false -qstep 0.001`, 9/7): `.expected` (OpenJPEG) is at
    most 4 from `native.bin` (14 157 samples differ).
- Conformance streams (JPEG-LS T.87, OpenJPH's HTJ2K test code-streams) are not versioned:
  `scripts/codec-conformance.sh` downloads them into `target/conformance/` with their SHA-256.
