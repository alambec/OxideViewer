# Video fixtures (BF-13)

Eight small streams of the same synthetic content, rebuilt by `scripts/video-fixtures.sh`
(content, reading of the decodings and `PROBE.json`/`EXPECTED.json`:
`scripts/highdicom/make_video_fixtures.py`). ffmpeg 9.0.2 only makes them, in the container
`linuxserver/ffmpeg@sha256:66fa8e2351fb78f9dad2c59c946be2658edcc529339320da3f2cf788312368af`
(libx264, libx265, mpeg2video, aac; GPL, never linked nor distributed, as DCMTK for the codec
fixtures); one thread everywhere, so two runs give the same bytes.

Content: 48 frames of 192 × 144 at 25 fps, written as yuv420p **BT.601 (SMPTE 170M), limited
range** by the exact formula. Frame *i* (0-based, display order): grey background (128, 128, 128);
a barcode of 8 blocks of 16 × 24 px at x = 32 + 16 k, y = 8, the frame number in binary, most
significant bit first, black for 0 and white for 1; a 16 × 16 square (230, 120, 220) at
x = 16 + 2 ⌊3i/2⌋, y = 48 + 2 |i mod 24 − 12|; four 32 × 32 patches at y = 100: red (180, 40, 40)
at x = 8, green (40, 160, 60) at 56, blue (40, 60, 180) at 104, yellow (200, 180, 40) at 152. Every
edge is on an even coordinate (4:2:0 chroma never straddles two colours) and everything lies
within 190 × 142.

| File | Container | Codec (WebCodecs) | Stream |
|---|---|---|---|
| `h264-baseline.h264` | Annex B | `avc1.42C01E` | Constrained Baseline, IDR every 24, POC type 2, **no colour description** (the default of a stream without one: BT.601 under 720 lines) |
| `h264-high-b.h264` | Annex B | `avc1.64001E` | High, 3 B pictures in a pyramid, closed GOP of 12 (IDR at 0, 12, 24, 36), POC type 0 (6-bit LSB) |
| `h264-high.ts` | MPEG-2 TS | `avc1.64001E` | the same encoding (AUD added by the muxer), PTS/DTS at 90 kHz, plus an **AAC track** (440 Hz, 16 kHz mono) |
| `h264-cropped.h264` | Annex B | `avc1.64001E` | High at **190 × 142**: coded 192 × 144, `frame_crop_right/bottom_offset` 1 (2 px) |
| `hevc-main.hevc` | Annex B | `hev1.1.6.L60.90` | Main, level 2, IDR_N_LP every 12, B pictures, VPS/SPS/PPS before each IDR |
| `mpeg2-mpml.m2v` | MPEG-2 ES | none (RFC 6381 `mp4v.61`) | MP@ML, open GOP N = 12, M = 3 (I at 0, 10, 22, 34, 46 in decoding order), sequence display extension BT.601 |
| `h264-main.mp4` | MP4, `moov` **before** `mdat` | `avc1.4D401E` | Main, no B, IDR every 12, constant rate (512 / 12800 s), `avcC`, as the Weasis video |
| `h264-high-vfr.mp4` | MP4, `moov` **after** `mdat` | `avc1.64001E` | High with B (`ctts`), **variable frame rate** (`stts` 1201, 1201, 1198 ticks of 1/30000 s in turn), an **AAC track**, as the OHIF video |

Every stream but `h264-baseline.h264` carries a colour description: primaries, transfer and
matrix 6 (SMPTE 170M), limited range. H.264 timing: `num_units_in_tick` 1, `time_scale` 50
(60000 in the variable-rate MP4); HEVC `vui_time_scale` 25; MPEG-2 `frame_rate_code` 3 (25).

- `PROBE.json`: per stream, size, SHA-256, container, ffprobe's summary, the other tracks
  (`other_streams`), the sequence headers as ffmpeg's `trace_headers` reads them, the codec
  string, and every access unit in decoding order (`bytes`, `key`, `type`, `nal_types`, POC or
  `temporal_reference`, `pts`/`dts`/`duration` in the stream's time base for TS and MP4,
  `present`: presentation rank). The script checks that the presentation order equals ffprobe's
  output order of picture types, and the PTS order where the container has PTS.
- `EXPECTED.json`: ffmpeg's decoding of each stream, per frame: the barcode (mean luma of 8 × 8 px
  at each block centre, threshold 125.5; exact for every frame of every stream, margin ≥ 109
  levels), the patch means over their inner 24 × 24 in decoded YCbCr (`ycbcr`) and in RGB by the
  exact BT.601 inverse (`rgb`; swscale's own conversion is biased by about −2). `content.source`
  is the same reading of the source samples: the decodings are within 1.2 RGB levels of it.
