//! Software decoding of MPEG-2 video (BF-13 task 7): no browser decodes it
//! (task 0), so the decode worker runs the decoder vendored from ArtCraft
//! (`oxideviewer-mpeg2`, `crates/mpeg2/README.md`) on the units of a
//! [`VideoIndex`], driven by [`plan_seek`] as WebCodecs is.
//!
//! Guards of the decoder's supply-chain audit, kept in front of it even
//! though its own caps hold:
//!
//! - **G1**: the whole stream is checked before decoding, and each chunk
//!   again as it is fed, with the decoder's own start codes and header
//!   parsers ([`mpeg2::check_chunk`]): Main or Simple profile, 4:2:0, no
//!   size extension, one picture size of at most [`super::MAX_MPEG2_SIZE`], no
//!   sequence header without its sequence extension (MPEG-1 refused).
//!   The decoder's memory budget is then that of the checked size.
//! - **G2**: one unit of the index per call (a frame picture or a pair of
//!   fields); a unit without picture or slice, or with more than two
//!   pictures, is skipped and counted ([`Mpeg2Decoder::skipped_units`]);
//!   the decoder's `access_units` is never called.
//! - **G3**: at most `2 × NumberOfFrames + 16` units when the attribute is
//!   given (real files are off by a few, BF-13 task 0), and the stream is
//!   the instance's ([`super::MAX_VIDEO_BYTES`]).
//!
//! Slices the decoder could not read are concealed (left black) and
//! counted ([`Mpeg2Decoder::concealed_slices`]), for the cell to say it
//! (G5).

#[cfg(test)]
mod tests;

use std::borrow::Cow;

use oxideviewer_mpeg2::budget::PictureShape;
use oxideviewer_mpeg2::{BUDGET_PICTURES, Decoder, Picture, PictureType};
use serde::{Deserialize, Serialize};

use super::mpeg2;
use super::{ColorSpace, DecoderState, PictureKind, SeekPlan, Video, VideoCodec, plan_seek};

/// Decoded frames kept for later requests: those that came out with the
/// one asked for and are presented after it.
pub const MPEG2_RESERVE: usize = 8;

/// Why an MPEG-2 video, or one of its frames, cannot be decoded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum Mpeg2Error {
    #[error("pas une vidéo MPEG-2 ({0})")]
    NotMpeg2(String),
    #[error("vidéo MPEG-1 non prise en charge (en-tête de séquence sans extension de séquence)")]
    Mpeg1,
    #[error(
        "profil et niveau MPEG-2 non pris en charge (0x{0:02X}) : profil principal ou simple seulement"
    )]
    Profile(u8),
    #[error("MPEG-2 en 4:2:2 ou 4:4:4 non pris en charge (chroma_format {0})")]
    Chroma(u8),
    #[error("extension de taille MPEG-2 non prise en charge")]
    SizeExtension,
    #[error("image MPEG-2 de {width} × {height} : au plus 1920 × 1152")]
    TooLarge { width: u32, height: u32 },
    #[error(
        "taille d'image MPEG-2 changeante : {} × {} puis {} × {}",
        first.0,
        first.1,
        then.0,
        then.1
    )]
    SizeChange { first: (u32, u32), then: (u32, u32) },
    #[error("{units} images MPEG-2 pour {declared} annoncées par Number of Frames")]
    TooManyUnits { units: usize, declared: u32 },
    #[error("image {0} hors de la vidéo")]
    OutOfRange(u32),
    #[error("image {0} non décodée (référence absente ou flux corrompu)")]
    NotDecoded(u32),
}

/// One decoded frame: 8-bit 4:2:0 planes, cropped to the visible size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mpeg2Frame {
    /// Its presentation rank (the frame number shown, from 0).
    pub present: u32,
    pub width: u32,
    pub height: u32,
    /// Luma, `width × height`.
    pub y: Vec<u8>,
    /// Chroma, `⌈width / 2⌉ × ⌈height / 2⌉` each.
    pub cb: Vec<u8>,
    pub cr: Vec<u8>,
    pub kind: PictureKind,
    /// A progressive frame (else two interlaced fields woven).
    pub progressive: bool,
}

/// Luma and chroma weights of a matrix (H.273 Table 4: K_R, K_B), `None`
/// for the identity (GBR, matrix 0).
fn weights(matrix: &str) -> Option<(f64, f64)> {
    Some(match matrix {
        "rgb" => return None,
        "bt709" => (0.2126, 0.0722),
        "bt2020-ncl" => (0.2627, 0.0593),
        // "bt470bg", "smpte170m" and anything else: BT.601.
        _ => (0.299, 0.114),
    })
}

impl Mpeg2Frame {
    /// Chroma plane width.
    pub fn chroma_width(&self) -> usize {
        self.width.div_ceil(2) as usize
    }

    /// RGBA (opaque), `width × height × 4` bytes, by the matrix and range
    /// of `color` ([`super::VideoIndex::color_space`]: the sequence display
    /// extension's, else BT.601 under 720 lines, limited range), as the
    /// WebCodecs path is configured. Each chroma sample covers its 2 × 2
    /// luma samples (no interpolation).
    pub fn to_rgba(&self, color: &ColorSpace) -> Vec<u8> {
        let (w, h) = (self.width as usize, self.height as usize);
        let cw = self.chroma_width();
        let mut out = vec![255u8; w * h * 4];
        if self.y.len() < w * h || self.cb.len() < cw * h.div_ceil(2) {
            return out;
        }
        // Normalised Y' = (Y − offset) · ys; Pb, Pr = (C − 128) · cs.
        let (offset, ys, cs) = if color.full_range {
            (0.0, 1.0 / 255.0, 1.0 / 255.0)
        } else {
            (16.0, 1.0 / 219.0, 1.0 / 224.0)
        };
        // 16-bit fixed point, in i32: |Y'| · gain < 2^25, a chroma term < 2^24.
        const ONE: f64 = 65536.0;
        let fixed = |v: f64| (v * 255.0 * ONE).round() as i32;
        let Some((kr, kb)) = weights(color.matrix) else {
            // GBR: Y is G, Cb is B, Cr is R.
            for (row, line) in out.chunks_exact_mut(w * 4).enumerate() {
                let crow = (row / 2) * cw;
                for (x, px) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    px[0] = self.cr[crow + x / 2];
                    px[1] = self.y[row * w + x];
                    px[2] = self.cb[crow + x / 2];
                }
            }
            return out;
        };
        let kg = 1.0 - kr - kb;
        let y_gain = fixed(ys);
        let r_cr = fixed(2.0 * (1.0 - kr) * cs);
        let b_cb = fixed(2.0 * (1.0 - kb) * cs);
        let g_cb = fixed(-2.0 * (1.0 - kb) * kb / kg * cs);
        let g_cr = fixed(-2.0 * (1.0 - kr) * kr / kg * cs);
        let offset = offset as i32;
        let clamp = |v: i32| ((v + (1 << 15)) >> 16).clamp(0, 255) as u8;
        for (row, line) in out.chunks_exact_mut(w * 4).enumerate() {
            let luma = &self.y[row * w..row * w + w];
            let crow = (row / 2) * cw;
            let (cbs, crs) = (&self.cb[crow..crow + cw], &self.cr[crow..crow + cw]);
            // Two pixels per chroma sample: its terms computed once.
            for (((px, l), &cb), &cr) in line.chunks_mut(8).zip(luma.chunks(2)).zip(cbs).zip(crs) {
                let (cb, cr) = (i32::from(cb) - 128, i32::from(cr) - 128);
                let (r, g, b) = (r_cr * cr, g_cb * cb + g_cr * cr, b_cb * cb);
                for (px, &y) in px.as_chunks_mut::<4>().0.iter_mut().zip(l) {
                    let y = (i32::from(y) - offset) * y_gain;
                    px[0] = clamp(y + r);
                    px[1] = clamp(y + g);
                    px[2] = clamp(y + b);
                }
            }
        }
        out
    }
}

/// The MPEG-2 decoder of one video, fed unit by unit along the
/// [`SeekPlan`]s of the frames asked for.
pub struct Mpeg2Decoder {
    decoder: Decoder,
    state: DecoderState,
    /// The checked picture size.
    size: (u32, u32),
    reserve: Vec<Mpeg2Frame>,
    skipped: usize,
    restarts: usize,
}

impl std::fmt::Debug for Mpeg2Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mpeg2Decoder")
            .field("state", &self.state)
            .field("size", &self.size)
            .field("reserve", &self.reserve.len())
            .field("skipped", &self.skipped)
            .field("restarts", &self.restarts)
            .finish_non_exhaustive()
    }
}

impl Mpeg2Decoder {
    /// A decoder for `video` (an MPEG-2 index), once its whole stream is
    /// checked (G1, G3); `number_of_frames` is the instance's Number of
    /// Frames ([`super::TimingHints::number_of_frames`]).
    pub fn new(video: &Video, number_of_frames: Option<u32>) -> Result<Mpeg2Decoder, Mpeg2Error> {
        let index = &video.index;
        if index.codec != VideoCodec::Mpeg2 {
            return Err(Mpeg2Error::NotMpeg2(index.codec.name().to_string()));
        }
        if let Some(declared) = number_of_frames.filter(|&n| n > 0) {
            let most = 2 * declared as usize + 16;
            if index.units.len() > most {
                return Err(Mpeg2Error::TooManyUnits {
                    units: index.units.len(),
                    declared,
                });
            }
        }
        let mut size = None;
        mpeg2::check_chunk(&index.parameter_sets, &mut size)?;
        for d in 0..index.units.len() {
            mpeg2::check_chunk(video.chunk(d), &mut size)?;
        }
        let size = size.ok_or(Mpeg2Error::Mpeg1)?;
        let mut decoder = Decoder::new();
        decoder.set_memory_budget(memory_budget(size));
        Ok(Mpeg2Decoder {
            decoder,
            state: DecoderState::default(),
            size,
            reserve: Vec::new(),
            skipped: 0,
            restarts: 0,
        })
    }

    /// The picture size checked (the sequence headers').
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Slices the decoder could not read so far, concealed (black).
    pub fn concealed_slices(&self) -> usize {
        self.decoder.errors()
    }

    /// Units skipped so far (no picture or slice, more than two pictures).
    pub fn skipped_units(&self) -> usize {
        self.skipped
    }

    /// Restarts from a key so far (seeks that could not continue).
    pub fn restarts(&self) -> usize {
        self.restarts
    }

    /// What the decoder was given (for tests and the cell's debug view).
    pub fn state(&self) -> DecoderState {
        self.state
    }

    /// Frame `present` (presentation rank): from the reserve, else after
    /// the units [`plan_seek`] gives (continuing, or restarting from a
    /// key). Frames that come out with it and are presented after it are
    /// kept ([`MPEG2_RESERVE`]), the others dropped.
    pub fn frame(&mut self, video: &Video, present: u32) -> Result<Mpeg2Frame, Mpeg2Error> {
        let index = &video.index;
        if present as usize >= index.frames() {
            return Err(Mpeg2Error::OutOfRange(present));
        }
        if let Some(k) = self.reserve.iter().position(|f| f.present == present) {
            let frame = self.reserve.remove(k);
            self.reserve.retain(|f| f.present > present);
            return Ok(frame);
        }
        // No key before it (a leading picture of an open GOP at the start).
        let plan = plan_seek(index, &self.state, present).ok_or(Mpeg2Error::NotDecoded(present))?;
        let restart = matches!(plan, SeekPlan::Restart { .. });
        if restart {
            self.decoder.reset();
            self.reserve.clear();
            self.restarts += 1;
        }
        // Each output is kept or dropped as it comes: a seek far into a
        // long GOP outputs a picture per unit.
        let mut found = None;
        let mut last = self.state.output.filter(|_| !restart);
        let mut size = Some(self.size);
        for d in plan.units() {
            let d = d as usize;
            let chunk = if restart && d as u32 == plan.units().start {
                video.key_chunk(d)
            } else {
                Cow::Borrowed(video.chunk(d))
            };
            // G1 again on the bytes fed, G2 one unit per call.
            let fed = match mpeg2::check_chunk(&chunk, &mut size) {
                Ok(fed) => fed,
                Err(e) => {
                    // Start from a key next time.
                    self.state = DecoderState::default();
                    return Err(e);
                }
            };
            if fed.pictures == 0 || fed.pictures > 2 || fed.slices == 0 {
                self.skipped += 1;
                continue;
            }
            let pts = i64::from(index.units[d].present);
            // An error is counted by the decoder (concealed slices) or
            // leaves the frame undecoded: said below.
            if let Ok(pictures) = self.decoder.decode(&chunk, pts) {
                self.keep(pictures, present, &mut found, &mut last);
            }
        }
        let mut sent = plan.sent(&self.state);
        if plan.flush() {
            let pictures = self.decoder.flush();
            self.keep(pictures, present, &mut found, &mut last);
        } else {
            sent.output = last;
        }
        self.state = sent;
        self.reserve.retain(|f| f.present > present);
        found.ok_or(Mpeg2Error::NotDecoded(present))
    }
}

impl Mpeg2Decoder {
    /// Sorts decoded pictures: `target` into `found`, those presented
    /// after it into the reserve (the [`MPEG2_RESERVE`] next ones), the
    /// others dropped; `last` is the last frame output.
    fn keep(
        &mut self,
        pictures: Vec<Picture>,
        target: u32,
        found: &mut Option<Mpeg2Frame>,
        last: &mut Option<u32>,
    ) {
        for picture in pictures {
            let frame = to_frame(picture);
            *last = Some(last.map_or(frame.present, |l| l.max(frame.present)));
            if frame.present == target {
                *found = Some(frame);
            } else if frame.present > target {
                self.reserve.push(frame);
                self.reserve.sort_by_key(|f| f.present);
                self.reserve.truncate(MPEG2_RESERVE);
            }
        }
    }
}

/// Bytes the decoder may hold for pictures of `size`: its
/// [`BUDGET_PICTURES`] pictures of whole macroblocks, rows of 32 lines
/// (interlaced sequences count macroblock rows by field pairs).
fn memory_budget((w, h): (u32, u32)) -> u64 {
    PictureShape {
        width: u64::from(w.div_ceil(16) * 16),
        height: u64::from(h.div_ceil(32) * 32),
        shift_x: 1,
        shift_y: 1,
        chroma_planes: 2,
        bytes_per_sample: 1,
    }
    .store_bytes(BUDGET_PICTURES)
    .unwrap_or(0)
}

fn to_frame(p: Picture) -> Mpeg2Frame {
    Mpeg2Frame {
        present: u32::try_from(p.pts).unwrap_or(u32::MAX),
        width: p.width,
        height: p.height,
        kind: match p.picture_type {
            PictureType::I | PictureType::D => PictureKind::I,
            PictureType::P => PictureKind::P,
            PictureType::B => PictureKind::B,
        },
        progressive: p.progressive_frame,
        y: p.y,
        cb: p.cb,
        cr: p.cr,
    }
}
