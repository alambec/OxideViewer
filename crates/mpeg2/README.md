# oxideviewer-mpeg2

The MPEG-2 video (ITU-T H.262 | ISO/IEC 13818-2) and MPEG-1 video decoder of ArtCraft's
craft-libs, vendored into the OxideViewer workspace (BF-13, task 7): pure Rust, no `unsafe`,
`thiserror` only, built for `wasm32-unknown-unknown`. OxideViewer drives it from
`oxideviewer_core::video::Mpeg2Decoder`, behind the guards of its supply-chain audit (only
Main or Simple profile 4:2:0 streams of at most 1920 x 1152, MPEG-1 refused, one access unit
per call); nothing else should call it directly.

Licence: **MIT OR Apache-2.0** (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`), Copyright (c) 2026
ArtCraft Team and the craft-libs contributors; the workspace's AGPL-3.0-only OR commercial
licence does not apply to this crate. OxideViewer takes it under the MIT License; its text and
copyright are reproduced in `THIRD-PARTY-NOTICES.txt` (`scripts/third-party-notices.hbs`,
since cargo-about leaves `publish = false` crates out).

## Origin

- Repository: https://github.com/storytold/craft-libs (organisation of ArtCraft), fetched with
  `git fetch --depth 1 origin af2b8cfe05af0759c04d035043f1a55a2fb6021e`.
- Revision: `af2b8cfe05af0759c04d035043f1a55a2fb6021e` (2026-11-19, "Consolidate video
  integration tests").
- Paths: `crates/video/src/mpeg2/` (decoder only) and `crates/video/src/budget.rs`, plus
  `crates/video/tests/it/mpeg2/hostile_dims.rs`; `LICENSE-MIT` and `LICENSE-APACHE` from the
  repository root, unchanged.
- The decoder was written for FilmCraft (`storytold/filmcraft`, `crates/mpeg2v`, 2026-10) and
  moved to craft-libs in `5e892217` (2026-11-11); the revision taken has the upstream fixes
  that the crates.io republication `filmcraft-mpeg2v` 0.9.0 lacks (area cap `cb2ac66c`, linear
  picture extension index `8119b36c`, bounded access-unit output `f9a2d66d`, stop after an
  overflow `db7fa4d0`, memory budget). That republication, by an unrelated account, is not used.

SHA-256 of the files as taken (before the changes below):

| Upstream file | Here | SHA-256 |
|---|---|---|
| `crates/video/src/mpeg2/mod.rs` | `src/lib.rs` | `b1075adf7b6ac71de271ba84509d140b433716ee85d411052934fadfee6db0ec` |
| `crates/video/src/mpeg2/bits.rs` | `src/bits.rs` | `5723d5ede7317ca540c215bda4bdec6a3549ae14ee9f2fcd6ae509b8ca1c6545` |
| `crates/video/src/mpeg2/headers.rs` | `src/headers.rs` | `bc5d0bc815caf31827a49220bd9133f3f2570c109f1fd756f8f76c7ac3d951b3` |
| `crates/video/src/mpeg2/idct.rs` | `src/idct.rs` | `45c8b92b697ec1e351808f0dc1e90fc2b3cae93fbc067e8666d64938021fb9ff` |
| `crates/video/src/mpeg2/mc.rs` | `src/mc.rs` | `99ec3027c727c478129fb7fa70701a6e1ec24ddd8aa70af61bd7cb70a0a857c0` |
| `crates/video/src/mpeg2/slice.rs` | `src/slice.rs` | `cc9299d3ef16eac1d580a38d626d941ed09d3dcfdf5ca4f5cd72c1d00e097835` |
| `crates/video/src/mpeg2/vlc.rs` | `src/vlc.rs` | `f86e1b0b9c2bf51fb42593161f38805ad86e85bb92ed5ba82e1880f7e31d40fb` |
| `crates/video/src/mpeg2/tests.rs` | `src/tests.rs` | `72813a0be9bbb98fb7a4815a8b56b55290e7851acb255507d466771044585004` |
| `crates/video/src/budget.rs` | `src/budget.rs` | `0fdb55bb62a6c32f04888277cc35912838ee648281ba8a4c08bba76d219cd00d` |
| `crates/video/tests/it/mpeg2/hostile_dims.rs` | `tests/hostile_dims.rs` | `bd03364a6b1d2122da8ba9d328e4cd673f994a51fd0af0f7ccd16b14caa2e5fe` |
| `LICENSE-MIT` | `LICENSE-MIT` | `2f42c0cafc8ad394d91373fe1f342aee5453850b151a51405c68cae9ada86d26` |
| `LICENSE-APACHE` | `LICENSE-APACHE` | `0d542e0c8804e39aa7f37eb00da5a762149dc682d7829451287e11b938e94594` |

Left out: `crates/video/src/mpeg2/encode/` (the encoder), `synth_tests.rs` (needs the
`craft-media-testkit` crate and ffmpeg), `README.md` (it documents the encoder and craft-video's
features; read it upstream), and the other codecs of craft-video.

## Changes

1. Module paths: `crate::mpeg2::` → `crate::`, `mod.rs` becomes `lib.rs`, `budget.rs` the
   module `budget`; the doc example names `oxideviewer_mpeg2`; the module doc no longer
   mentions the encoder.
2. Removed: the encoder (`pub mod encode`, its re-exports, feature `mpeg2-encode`) and the
   rayon slice threads (feature `threads`, `Decoder::set_threads`, the `threads` field and
   argument, the parallel branch of `decode_picture`): slices always decode in order on the
   calling thread, which upstream's tests show gives the same pictures.
3. `#![forbid(unsafe_code)]` (upstream's workspace lint) and upstream craft-video's
   `deny(clippy::unwrap_used, expect_used, panic, unimplemented, todo, unreachable)`, outside
   tests (upstream allows them in tests by its `clippy.toml`).
4. `BUDGET_PICTURES` is `pub`, for the caller to size the memory budget.
5. **Bug fix** (`slice.rs`, `DC_PRED_LIMIT`): the intra DC predictor is refused (a slice error,
   the slice concealed) beyond ±2^16. MPEG-1 slices may span rows, so a forged slice of tens of
   thousands of intra macroblocks at +2047 made `dc_pred * 8` overflow `i32` (a panic with
   overflow checks, wrong samples without); no conforming stream leaves 0..=2047. Found by
   OxideViewer's audit (F4), to be reported upstream. Test: `tests/mpeg1_dc.rs` (OxideViewer's).
6. An SPDX line (`MIT OR Apache-2.0`), the copyright and the origin at the top of each file.
7. Formatted by `cargo fmt` with OxideViewer's settings (rustfmt defaults; upstream uses
   `max_width = 150`), so lines are wrapped differently from upstream. No other change:
   `diff` against upstream after `rustfmt` of both sides at the same settings shows only the
   changes above.

## Tests

`cargo test -p oxideviewer-mpeg2`: upstream's unit tests (VLC tables and Kraft sums, IEEE 1180
IDCT accuracy, scans, start codes, motion compensation, a hand-built intra picture, truncation
and 3000 mutations), upstream's `hostile_dims` (area cap, memory budget, bounded access-unit
output, no stale references after a refusal) and `mpeg1_dc`. Decoding accuracy, seeks, guards,
mutations and memory are tested where OxideViewer drives it: `crates/core/src/video/mpeg2_decode/`
and `crates/core/tests/mpeg2_memory.rs`.
