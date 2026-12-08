//! Decoding of frames in their stored transfer syntax: native, RLE
//! Lossless (`rle`), JPEG 8-bit DCT and lossless (`jpeg`), 12-bit JPEG DCT
//! (`jpeg12`), JPEG-LS (`jpeg_ls`), JPEG 2000 Part 1 (`j2k`) and HTJ2K
//! (`htj2k`). One function,
//! `codec_for`, says which codec reads a frame, from its syntax and, within
//! a family, its stream;
//! every codec rebuilds native little-endian samples, then `decode_native`
//! applies the pixel module (bits stored, sign, planar configuration) as
//! for native data. `headers` reads the headers of the streams without
//! decoding them.

pub mod headers;
mod htj2k;
mod j2k;
mod jpeg;
mod jpeg12;
mod jpeg_ls;
mod rle;
#[cfg(test)]
mod test_support;

use super::color::effective_photometric;
use super::decode::{DecodeError, ImageFrame, decode_native, frame_byte_len};
use crate::study::{Photometric, PixelModule};

/// Transfer syntax UIDs (PS3.6 A-1).
pub mod ts {
    pub const IMPLICIT_LE: &str = "1.2.840.10008.1.2";
    pub const EXPLICIT_LE: &str = "1.2.840.10008.1.2.1";
    pub const DEFLATED_LE: &str = "1.2.840.10008.1.2.1.99";
    pub const RLE: &str = "1.2.840.10008.1.2.5";
    pub const JPEG_BASELINE: &str = "1.2.840.10008.1.2.4.50";
    pub const JPEG_EXTENDED: &str = "1.2.840.10008.1.2.4.51";
    pub const JPEG_LOSSLESS: &str = "1.2.840.10008.1.2.4.57";
    pub const JPEG_LOSSLESS_SV1: &str = "1.2.840.10008.1.2.4.70";
    pub const JPEG_LS_LOSSLESS: &str = "1.2.840.10008.1.2.4.80";
    pub const JPEG_LS_NEAR_LOSSLESS: &str = "1.2.840.10008.1.2.4.81";
    pub const J2K_LOSSLESS: &str = "1.2.840.10008.1.2.4.90";
    pub const J2K: &str = "1.2.840.10008.1.2.4.91";
    pub const HTJ2K_LOSSLESS: &str = "1.2.840.10008.1.2.4.201";
    pub const HTJ2K_LOSSLESS_RPCL: &str = "1.2.840.10008.1.2.4.202";
    pub const HTJ2K: &str = "1.2.840.10008.1.2.4.203";

    /// The UID name PS3.6 gives each active transfer syntax of images
    /// (Table A-1), decoded here or not; `None` for any other UID
    /// (retired syntaxes included).
    pub fn name(uid: &str) -> Option<&'static str> {
        NAMES.iter().find(|(u, _)| *u == uid).map(|(_, name)| *name)
    }

    pub(super) const NAMES: [(&str, &str); 44] = [
        (IMPLICIT_LE, "Implicit VR Little Endian"),
        (EXPLICIT_LE, "Explicit VR Little Endian"),
        (
            "1.2.840.10008.1.2.1.98",
            "Encapsulated Uncompressed Explicit VR Little Endian",
        ),
        (DEFLATED_LE, "Deflated Explicit VR Little Endian"),
        (JPEG_BASELINE, "JPEG Baseline (Process 1)"),
        (JPEG_EXTENDED, "JPEG Extended (Process 2 & 4)"),
        (
            JPEG_LOSSLESS,
            "JPEG Lossless, Non-Hierarchical (Process 14)",
        ),
        (
            JPEG_LOSSLESS_SV1,
            "JPEG Lossless, Non-Hierarchical, First-Order Prediction (Process 14 [Selection Value 1])",
        ),
        (JPEG_LS_LOSSLESS, "JPEG-LS Lossless Image Compression"),
        (
            JPEG_LS_NEAR_LOSSLESS,
            "JPEG-LS Lossy (Near-Lossless) Image Compression",
        ),
        (J2K_LOSSLESS, "JPEG 2000 Image Compression (Lossless Only)"),
        (J2K, "JPEG 2000 Image Compression"),
        (
            "1.2.840.10008.1.2.4.92",
            "JPEG 2000 Part 2 Multi-component Image Compression (Lossless Only)",
        ),
        (
            "1.2.840.10008.1.2.4.93",
            "JPEG 2000 Part 2 Multi-component Image Compression",
        ),
        ("1.2.840.10008.1.2.4.94", "JPIP Referenced"),
        ("1.2.840.10008.1.2.4.95", "JPIP Referenced Deflate"),
        ("1.2.840.10008.1.2.4.100", "MPEG2 Main Profile / Main Level"),
        (
            "1.2.840.10008.1.2.4.100.1",
            "Fragmentable MPEG2 Main Profile / Main Level",
        ),
        ("1.2.840.10008.1.2.4.101", "MPEG2 Main Profile / High Level"),
        (
            "1.2.840.10008.1.2.4.101.1",
            "Fragmentable MPEG2 Main Profile / High Level",
        ),
        (
            "1.2.840.10008.1.2.4.102",
            "MPEG-4 AVC/H.264 High Profile / Level 4.1",
        ),
        (
            "1.2.840.10008.1.2.4.102.1",
            "Fragmentable MPEG-4 AVC/H.264 High Profile / Level 4.1",
        ),
        (
            "1.2.840.10008.1.2.4.103",
            "MPEG-4 AVC/H.264 BD-compatible High Profile / Level 4.1",
        ),
        (
            "1.2.840.10008.1.2.4.103.1",
            "Fragmentable MPEG-4 AVC/H.264 BD-compatible High Profile / Level 4.1",
        ),
        (
            "1.2.840.10008.1.2.4.104",
            "MPEG-4 AVC/H.264 High Profile / Level 4.2 For 2D Video",
        ),
        (
            "1.2.840.10008.1.2.4.104.1",
            "Fragmentable MPEG-4 AVC/H.264 High Profile / Level 4.2 For 2D Video",
        ),
        (
            "1.2.840.10008.1.2.4.105",
            "MPEG-4 AVC/H.264 High Profile / Level 4.2 For 3D Video",
        ),
        (
            "1.2.840.10008.1.2.4.105.1",
            "Fragmentable MPEG-4 AVC/H.264 High Profile / Level 4.2 For 3D Video",
        ),
        (
            "1.2.840.10008.1.2.4.106",
            "MPEG-4 AVC/H.264 Stereo High Profile / Level 4.2",
        ),
        (
            "1.2.840.10008.1.2.4.106.1",
            "Fragmentable MPEG-4 AVC/H.264 Stereo High Profile / Level 4.2",
        ),
        (
            "1.2.840.10008.1.2.4.107",
            "HEVC/H.265 Main Profile / Level 5.1",
        ),
        (
            "1.2.840.10008.1.2.4.108",
            "HEVC/H.265 Main 10 Profile / Level 5.1",
        ),
        ("1.2.840.10008.1.2.4.110", "JPEG XL Lossless"),
        ("1.2.840.10008.1.2.4.111", "JPEG XL JPEG Recompression"),
        ("1.2.840.10008.1.2.4.112", "JPEG XL"),
        (
            HTJ2K_LOSSLESS,
            "High-Throughput JPEG 2000 Image Compression (Lossless Only)",
        ),
        (
            HTJ2K_LOSSLESS_RPCL,
            "High-Throughput JPEG 2000 with RPCL Options Image Compression (Lossless Only)",
        ),
        (HTJ2K, "High-Throughput JPEG 2000 Image Compression"),
        ("1.2.840.10008.1.2.4.204", "JPIP HTJ2K Referenced"),
        ("1.2.840.10008.1.2.4.205", "JPIP HTJ2K Referenced Deflate"),
        (RLE, "RLE Lossless"),
        (
            "1.2.840.10008.1.2.7.1",
            "SMPTE ST 2110-20 Uncompressed Progressive Active Video",
        ),
        (
            "1.2.840.10008.1.2.7.2",
            "SMPTE ST 2110-20 Uncompressed Interlaced Active Video",
        ),
        ("1.2.840.10008.1.2.8.1", "Deflated Image Frame Compression"),
    ];
}

/// The decoder of a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// Native samples (Implicit, Explicit or Deflated VR Little Endian:
    /// frames come inflated).
    Native,
    /// RLE Lossless, decoded here.
    Rle,
    /// `jpeg-decoder`: 8-bit DCT (baseline and extended) and lossless.
    Jpeg,
    /// `oxiarc-jpeg`: 12-bit DCT (SOF1 at P = 12), whatever the JPEG
    /// syntax says.
    Jpeg12,
    /// `codecsls`: JPEG-LS lossless and near-lossless.
    JpegLs,
    /// `hayro-jpeg2000`: JPEG 2000 Part 1, whatever the JPEG 2000 syntax
    /// says.
    J2k,
    /// `htj2k`: HTJ2K (Part 15) codestreams, whatever the JPEG 2000 syntax
    /// says.
    Htj2k,
    /// A video syntax (MPEG-2, H.264, HEVC: `crate::video`): the stream is
    /// one, not frames, read whole by the video cell; never transcoded by
    /// the server (which cannot, and is not asked).
    Video,
    /// No decoder here: the server has to transcode the frame.
    Unsupported,
}

/// The codec that reads a frame of transfer syntax `uid`, the only place
/// that chooses one. `bytes` is the frame, empty when only the syntax is
/// known. Within a family the stream chooses: a JPEG whose frame header is
/// SOF1 at P = 12 goes to `jpeg12`, any other (or one without a readable
/// header) to `jpeg-decoder`; in the JPEG 2000 family (.90, .91, .201,
/// .202, .203) a codestream that says it is HTJ2K (Rsiz bit 14, or Part 15
/// in CAP) goes to `htj2k`, a Part 1 one to hayro, and one without a
/// readable main header to the decoder its syntax names.
pub fn codec_for(uid: &str, bytes: &[u8]) -> Codec {
    match uid {
        ts::IMPLICIT_LE | ts::EXPLICIT_LE | ts::DEFLATED_LE => Codec::Native,
        ts::RLE => Codec::Rle,
        ts::JPEG_BASELINE | ts::JPEG_EXTENDED | ts::JPEG_LOSSLESS | ts::JPEG_LOSSLESS_SV1 => {
            match headers::jpeg_frame_header(bytes) {
                Ok(frame) if jpeg12::is_jpeg12(&frame) => Codec::Jpeg12,
                _ => Codec::Jpeg,
            }
        }
        ts::JPEG_LS_LOSSLESS | ts::JPEG_LS_NEAR_LOSSLESS => Codec::JpegLs,
        ts::J2K_LOSSLESS | ts::J2K | ts::HTJ2K_LOSSLESS | ts::HTJ2K_LOSSLESS_RPCL | ts::HTJ2K => {
            match headers::j2k_codestream_info(bytes) {
                Ok(info) if info.is_ht() => Codec::Htj2k,
                Ok(_) => Codec::J2k,
                Err(_) if matches!(uid, ts::J2K_LOSSLESS | ts::J2K) => Codec::J2k,
                Err(_) => Codec::Htj2k,
            }
        }
        uid if crate::video::is_video_syntax(uid) => Codec::Video,
        _ => Codec::Unsupported,
    }
}

/// Whether frames in transfer syntax `uid` can be decoded here (some
/// variants may still be refused by the codec, e.g. 12-bit colour JPEG):
/// `codec_for` without the stream. A video syntax has no frames to decode.
pub fn is_supported(uid: &str) -> bool {
    !matches!(codec_for(uid, &[]), Codec::Unsupported | Codec::Video)
}

/// The transfer syntax of a frame of `len` bytes received from a WADO-RS
/// server: the `transfer-syntax` parameter of its part (`param`; `*` says
/// nothing); without one, Explicit VR Little Endian when `len` is that of a
/// native frame of `pm` (padded to an even length or not; a 4:2:2 frame
/// counts 2 bytes per pixel as stored, 3 once converted to RGB by the
/// server, `color::effective_photometric`); else `otherwise`: the syntax
/// the instance's metadata say it is stored in
/// (`InstanceMeta::stored_syntax`) for a frame asked in its stored syntax,
/// Explicit VR Little Endian for a frame asked transcoded; `None` when
/// nothing says it, never a guess at compressed bytes.
pub fn frame_syntax(
    param: Option<&str>,
    len: usize,
    pm: &PixelModule,
    otherwise: Option<&str>,
) -> Option<String> {
    let given = |uid: Option<&str>| {
        uid.map(str::trim)
            .filter(|uid| !uid.is_empty() && *uid != "*")
            .map(str::to_owned)
    };
    if let Some(uid) = given(param) {
        return Some(uid);
    }
    let is_len = |n: usize| len == n || (n % 2 == 1 && len == n + 1);
    let native = frame_byte_len(pm).is_some_and(is_len)
        || (pm.photometric.is_422() && full_len(pm).is_ok_and(is_len));
    if native {
        return Some(ts::EXPLICIT_LE.to_owned());
    }
    given(otherwise)
}

fn unsupported_syntax(uid: &str) -> DecodeError {
    DecodeError::Unsupported(format!("syntaxe de transfert {uid}"))
}

/// A frame of a video syntax: no server fallback (`DecodeError::Video` is
/// not `Unsupported`).
fn video_syntax(uid: &str) -> DecodeError {
    DecodeError::Video(uid.to_owned())
}

/// A decoded frame and the photometric interpretation of its samples:
/// `Rgb` for every colour frame (YCbCr is converted here, whatever the
/// syntax), the stored interpretation otherwise.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedImage {
    pub frame: ImageFrame,
    pub photometric: Photometric,
}

/// Decodes one frame delivered in transfer syntax `uid`. `stored_syntax`
/// is the syntax the instance is stored in, when known: a frame the server
/// transcoded to native may hold RGB though the metadata still say YCbCr
/// (`color::effective_photometric`).
pub fn decode_frame(
    bytes: &[u8],
    uid: &str,
    pm: &PixelModule,
    stored_syntax: Option<&str>,
) -> Result<DecodedImage, DecodeError> {
    match codec_for(uid, bytes) {
        Codec::Native => {
            let pm = PixelModule {
                photometric: effective_photometric(pm, stored_syntax, uid, bytes.len()),
                ..pm.clone()
            };
            rebuilt(bytes, &pm, pm.photometric.clone(), pm.planar_configuration)
        }
        Codec::Rle => {
            let native = rle::decode_rle(bytes, pm)?;
            rebuilt(&native, pm, full_samples(pm)?, 0)
        }
        Codec::Jpeg => {
            let (native, rgb) = jpeg::decode_jpeg(bytes, pm)?;
            let delivered = if rgb {
                Photometric::Rgb
            } else {
                pm.photometric.clone()
            };
            rebuilt(&native, pm, delivered, 0)
        }
        Codec::Jpeg12 => {
            let native = jpeg12::decode_jpeg12(bytes, pm)?;
            rebuilt(&native, pm, pm.photometric.clone(), 0)
        }
        Codec::JpegLs => {
            let native = jpeg_ls::decode_jpeg_ls(bytes, pm)?;
            rebuilt(&native, pm, full_samples(pm)?, 0)
        }
        Codec::J2k => {
            let native = j2k::decode_j2k(bytes, pm)?;
            rebuilt(&native, pm, j2k::delivered(bytes, pm)?, 0)
        }
        Codec::Htj2k => {
            // The same rule as for Part 1: RCT/ICT undone by the decoder.
            let native = htj2k::decode_htj2k(bytes, pm)?;
            rebuilt(&native, pm, j2k::delivered(bytes, pm)?, 0)
        }
        Codec::Video => Err(video_syntax(uid)),
        Codec::Unsupported => Err(unsupported_syntax(uid)),
    }
}

/// The native little-endian samples of one grayscale frame stored in
/// transfer syntax `uid`, as native Pixel Data would hold them, for objects
/// that read their samples themselves (e.g. SEG frames). With 1 bit
/// allocated, RLE gives the bytes of its single segment, up to one per
/// pixel: packed bits when it holds about an eighth of the pixels, one byte
/// per pixel otherwise (the caller tells them apart by length); the other
/// codecs code one byte per pixel.
pub fn decode_to_native(bytes: &[u8], uid: &str, pm: &PixelModule) -> Result<Vec<u8>, DecodeError> {
    if pm.samples_per_pixel != 1 {
        return Err(DecodeError::Unsupported(format!(
            "{} échantillons par pixel",
            pm.samples_per_pixel
        )));
    }
    let codec = codec_for(uid, bytes);
    let byte_pixels = PixelModule {
        bits_allocated: 8,
        bits_stored: 8,
        high_bit: 7,
        signed: false,
        ..pm.clone()
    };
    let pm = if pm.bits_allocated == 1 && codec != Codec::Rle {
        &byte_pixels
    } else {
        pm
    };
    match codec {
        Codec::Native => Ok(bytes.to_vec()),
        Codec::Rle if pm.bits_allocated == 1 => rle::decode_rle_bits(bytes, pm),
        Codec::Rle => rle::decode_rle(bytes, pm),
        Codec::Jpeg => jpeg::decode_jpeg(bytes, pm).map(|(native, _)| native),
        Codec::Jpeg12 => jpeg12::decode_jpeg12(bytes, pm),
        Codec::JpegLs => jpeg_ls::decode_jpeg_ls(bytes, pm),
        Codec::J2k => j2k::decode_j2k(bytes, pm),
        Codec::Htj2k => htj2k::decode_htj2k(bytes, pm),
        Codec::Video => Err(video_syntax(uid)),
        Codec::Unsupported => Err(unsupported_syntax(uid)),
    }
}

/// The interpretation of a codec's colour samples, one triplet per pixel,
/// when it has not converted them: 4:2:2 comes out of it expanded.
fn full_samples(pm: &PixelModule) -> Result<Photometric, DecodeError> {
    match &pm.photometric {
        Photometric::YbrFull422 => Ok(Photometric::YbrFull),
        Photometric::YbrPartial422 if pm.samples_per_pixel == 3 => Err(DecodeError::Unsupported(
            "YBR_PARTIAL_422 compressé sans conversion".into(),
        )),
        other => Ok(other.clone()),
    }
}

/// Decodes native samples of interpretation `delivered` and planar
/// configuration `planar` (as delivered in native syntax, or produced by a
/// codec: interleaved): colour comes out as interleaved RGB.
fn rebuilt(
    native: &[u8],
    pm: &PixelModule,
    delivered: Photometric,
    planar: u16,
) -> Result<DecodedImage, DecodeError> {
    let native_pm = PixelModule {
        planar_configuration: planar,
        photometric: delivered,
        ..pm.clone()
    };
    let frame = decode_native(native, &native_pm)?;
    let photometric = if pm.samples_per_pixel == 3 {
        Photometric::Rgb
    } else {
        native_pm.photometric
    };
    Ok(DecodedImage { frame, photometric })
}

/// Bytes of a frame with every sample of every pixel (4:2:2 expanded), as
/// codecs produce it.
fn full_len(pm: &PixelModule) -> Result<usize, DecodeError> {
    let full = PixelModule {
        photometric: if pm.photometric.is_422() {
            Photometric::YbrFull
        } else {
            pm.photometric.clone()
        },
        ..pm.clone()
    };
    frame_byte_len(&full).ok_or(DecodeError::TooLarge)
}

fn pixel_count(pm: &PixelModule) -> usize {
    usize::from(pm.rows) * usize::from(pm.columns)
}

/// Bytes per sample in the native layout.
fn sample_bytes(pm: &PixelModule) -> Result<usize, DecodeError> {
    match pm.bits_allocated {
        8 => Ok(1),
        16 => Ok(2),
        32 => Ok(4),
        other => Err(DecodeError::Unsupported(format!("{other} bits alloués"))),
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{chart, fixture, phantom, reference, rendered, worst_against};
    use super::*;
    use crate::image::PixelData;

    #[test]
    fn syntax_of_a_part_without_parameter() {
        let pm = phantom(false);
        let native = frame_byte_len(&pm).unwrap();
        // The part's parameter wins, whatever the length or the metadata.
        assert_eq!(
            frame_syntax(Some(ts::JPEG_LS_LOSSLESS), native, &pm, Some(ts::RLE)).as_deref(),
            Some(ts::JPEG_LS_LOSSLESS)
        );
        // Without one (or with `*`), a native frame's length is native.
        for param in [None, Some("*"), Some(" ")] {
            assert_eq!(
                frame_syntax(param, native, &pm, Some(ts::HTJ2K)).as_deref(),
                Some(ts::EXPLICIT_LE)
            );
        }
        // Any other length: the syntax the metadata say it is stored in.
        assert_eq!(
            frame_syntax(None, 1234, &pm, Some(ts::HTJ2K)).as_deref(),
            Some(ts::HTJ2K)
        );
        assert_eq!(frame_syntax(Some("*"), 1234, &pm, Some("*")), None);
        // Nothing says it: no guess.
        assert_eq!(frame_syntax(None, 1234, &pm, None), None);
        // An odd native length padded to an even one is still native.
        let odd = PixelModule {
            rows: 3,
            columns: 3,
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            ..pm
        };
        assert_eq!(
            frame_syntax(None, 10, &odd, None).as_deref(),
            Some(ts::EXPLICIT_LE)
        );
        assert_eq!(frame_syntax(None, 11, &odd, None), None);
    }

    #[test]
    fn a_422_frame_converted_to_rgb_is_native() {
        // A YBR_FULL_422 instance: 2 bytes per pixel as stored, 3 once the
        // server converted it to RGB while transcoding
        // (`color::effective_photometric`): both are native frames.
        let pm = PixelModule {
            rows: 2,
            columns: 4,
            samples_per_pixel: 3,
            photometric: Photometric::YbrFull422,
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            signed: false,
            planar_configuration: 0,
            number_of_frames: 1,
        };
        for len in [16, 24] {
            assert_eq!(
                frame_syntax(None, len, &pm, Some(ts::JPEG_BASELINE)).as_deref(),
                Some(ts::EXPLICIT_LE),
                "{len} bytes"
            );
        }
        assert_eq!(
            frame_syntax(None, 20, &pm, Some(ts::JPEG_BASELINE)).as_deref(),
            Some(ts::JPEG_BASELINE)
        );
    }

    #[test]
    fn lossless_codecs_match_the_native_frame() {
        let unsigned = phantom(false);
        let expected = reference(fixture!("native"), &unsigned);
        assert!(matches!(expected.data, PixelData::U16(_)));
        for (name, bytes, uid) in [
            ("rle", fixture!("rle"), ts::RLE),
            (
                "jpeg-lossless",
                fixture!("jpeg-lossless"),
                ts::JPEG_LOSSLESS,
            ),
            (
                "jpeg-lossless-sv1",
                fixture!("jpeg-lossless-sv1"),
                ts::JPEG_LOSSLESS_SV1,
            ),
            ("j2k-lossless", fixture!("j2k-lossless"), ts::J2K_LOSSLESS),
        ] {
            let decoded =
                decode_frame(bytes, uid, &unsigned, None).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(decoded.frame, expected, "{name}");
            assert_eq!(decoded.photometric, Photometric::Monochrome2);
        }
    }

    #[test]
    fn signed_samples_keep_their_sign() {
        let signed = phantom(true);
        let expected = reference(fixture!("signed-native"), &signed);
        // The 300 HU sphere in the middle, air (-1000) in a corner.
        assert_eq!(expected.stored_value(128, 128), Some(300.0));
        assert_eq!(expected.stored_value(0, 0), Some(-1000.0));
        for (name, bytes, uid) in [
            ("signed-rle", fixture!("signed-rle"), ts::RLE),
            (
                "signed-jpeg-lossless-sv1",
                fixture!("signed-jpeg-lossless-sv1"),
                ts::JPEG_LOSSLESS_SV1,
            ),
            (
                "signed-j2k-lossless",
                fixture!("signed-j2k-lossless"),
                ts::J2K_LOSSLESS,
            ),
        ] {
            let decoded =
                decode_frame(bytes, uid, &signed, None).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(decoded.frame, expected, "{name}");
        }
    }

    #[test]
    fn lossy_j2k_and_12_bit_jpeg_are_close() {
        let unsigned = phantom(false);
        let expected = reference(fixture!("native"), &unsigned);
        let decoded = decode_frame(fixture!("j2k"), ts::J2K, &unsigned, None).unwrap();
        let (PixelData::U16(a), PixelData::U16(b)) = (&decoded.frame.data, &expected.data) else {
            panic!("16-bit frames expected");
        };
        let worst = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(worst <= 16, "worst error {worst}");
        // 12-bit DCT within DCMTK's error (stored as HU + 2023 instead of
        // HU + 1024); JPEG-LS is decoded exactly.
        let decoded = decode_frame(
            fixture!("jpeg-extended"),
            ts::JPEG_EXTENDED,
            &unsigned,
            None,
        )
        .unwrap();
        let PixelData::U16(a) = &decoded.frame.data else {
            panic!("16-bit frame expected");
        };
        let worst = a
            .iter()
            .zip(b)
            .map(|(x, y)| x.abs_diff(y + 999))
            .max()
            .unwrap();
        assert!(worst <= 17, "worst error {worst}");
        assert!(is_supported(ts::JPEG_LS_LOSSLESS));
        assert_eq!(
            decode_frame(fixture!("jpeg-ls"), ts::JPEG_LS_LOSSLESS, &unsigned, None)
                .unwrap()
                .frame,
            expected
        );
    }

    #[test]
    fn jpeg_of_other_dimensions_is_refused_before_decoding() {
        let mut pm = phantom(false);
        pm.rows = 512;
        assert_eq!(
            decode_frame(fixture!("jpeg-lossless"), ts::JPEG_LOSSLESS, &pm, None),
            Err(DecodeError::Unsupported(
                "JPEG 256×256 pour une image 256×512".into()
            ))
        );
        let mut pm = phantom(false);
        pm.columns = 128;
        assert!(matches!(
            decode_frame(fixture!("j2k-lossless"), ts::J2K_LOSSLESS, &pm, None),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn ybr_full_to_rgb_matches_pydicom_on_the_chart() {
        for (bytes, photometric, expected) in [
            (
                fixture!("color-ybr-full"),
                Photometric::YbrFull,
                rendered!("color-ybr-full"),
            ),
            (
                fixture!("color-ybr-full-422"),
                Photometric::YbrFull422,
                rendered!("color-ybr-full-422"),
            ),
        ] {
            let worst = test_support::check_colour(
                bytes,
                ts::EXPLICIT_LE,
                photometric.clone(),
                expected,
                false,
            );
            assert!(worst <= 2, "{photometric:?}: worst {worst}");
        }
    }

    #[test]
    fn native_ybr_partial_422() {
        let worst = test_support::check_colour(
            fixture!("color-ybr-partial-422"),
            ts::EXPLICIT_LE,
            Photometric::YbrPartial422,
            rendered!("color-ybr-partial-422"),
            false,
        );
        assert!(worst <= 2, "worst {worst}");
    }

    #[test]
    fn server_transcoded_frames_are_read_as_what_they_hold() {
        // A JPEG YBR_FULL_422 delivered in native syntax by Orthanc: RGB.
        let rgb = rendered!("color-ybr-full");
        let decoded = decode_frame(
            rgb,
            ts::EXPLICIT_LE,
            &chart(Photometric::YbrFull422),
            Some(ts::JPEG_BASELINE),
        )
        .unwrap();
        assert_eq!(worst_against(&decoded, rgb, false), 0);
        // A JPEG-LS YBR_FULL delivered in native syntax: still YCbCr.
        let decoded = decode_frame(
            fixture!("color-ybr-full"),
            ts::EXPLICIT_LE,
            &chart(Photometric::YbrFull),
            Some(ts::JPEG_LS_LOSSLESS),
        )
        .unwrap();
        assert!(worst_against(&decoded, rendered!("color-ybr-full"), false) <= 2);
    }

    #[test]
    fn one_codec_per_syntax() {
        for (uid, codec) in [
            (ts::IMPLICIT_LE, Codec::Native),
            (ts::EXPLICIT_LE, Codec::Native),
            (ts::DEFLATED_LE, Codec::Native),
            (ts::RLE, Codec::Rle),
            (ts::JPEG_BASELINE, Codec::Jpeg),
            (ts::JPEG_EXTENDED, Codec::Jpeg),
            (ts::JPEG_LOSSLESS, Codec::Jpeg),
            (ts::JPEG_LOSSLESS_SV1, Codec::Jpeg),
            (ts::J2K_LOSSLESS, Codec::J2k),
            (ts::J2K, Codec::J2k),
            (ts::JPEG_LS_LOSSLESS, Codec::JpegLs),
            (ts::JPEG_LS_NEAR_LOSSLESS, Codec::JpegLs),
            (ts::HTJ2K_LOSSLESS, Codec::Htj2k),
            (ts::HTJ2K_LOSSLESS_RPCL, Codec::Htj2k),
            (ts::HTJ2K, Codec::Htj2k),
            ("1.2.840.10008.1.2.4.110", Codec::Unsupported),
            ("1.2.840.10008.1.2.2", Codec::Unsupported),
        ] {
            assert_eq!(codec_for(uid, &[]), codec, "{uid}");
            assert_eq!(is_supported(uid), codec != Codec::Unsupported, "{uid}");
        }
        let jxl = "1.2.840.10008.1.2.4.110";
        assert_eq!(
            decode_frame(&[], jxl, &phantom(false), None),
            Err(DecodeError::Unsupported(
                "syntaxe de transfert 1.2.840.10008.1.2.4.110".into()
            ))
        );
        assert_eq!(
            decode_to_native(&[], jxl, &phantom(false)),
            Err(DecodeError::Unsupported(
                "syntaxe de transfert 1.2.840.10008.1.2.4.110".into()
            ))
        );
    }

    #[test]
    fn video_syntaxes_are_not_sent_to_the_server_fallback() {
        for uid in [
            "1.2.840.10008.1.2.4.100",
            "1.2.840.10008.1.2.4.100.1",
            "1.2.840.10008.1.2.4.102",
            "1.2.840.10008.1.2.4.103.1",
            "1.2.840.10008.1.2.4.106",
            "1.2.840.10008.1.2.4.107",
            "1.2.840.10008.1.2.4.108",
        ] {
            assert_eq!(codec_for(uid, &[]), Codec::Video, "{uid}");
            assert!(!is_supported(uid), "{uid}");
            // Not `Unsupported`, the error the viewer answers with server
            // transcoding: a permanent failure of the frame.
            let e = decode_frame(&[0, 0, 0, 1], uid, &phantom(false), None).unwrap_err();
            assert_eq!(e, DecodeError::Video(uid.into()));
            assert!(!matches!(e, DecodeError::Unsupported(_)));
            assert_eq!(
                decode_to_native(&[], uid, &phantom(false)),
                Err(DecodeError::Video(uid.into()))
            );
        }
    }

    #[test]
    fn syntax_names_come_from_ps3_6() {
        assert_eq!(
            ts::name(ts::JPEG_LS_NEAR_LOSSLESS),
            Some("JPEG-LS Lossy (Near-Lossless) Image Compression")
        );
        assert_eq!(
            ts::name(ts::HTJ2K_LOSSLESS_RPCL),
            Some("High-Throughput JPEG 2000 with RPCL Options Image Compression (Lossless Only)")
        );
        assert_eq!(
            ts::name("1.2.840.10008.1.2.4.110"),
            Some("JPEG XL Lossless")
        );
        assert_eq!(
            ts::name("1.2.840.10008.1.2.4.102"),
            Some("MPEG-4 AVC/H.264 High Profile / Level 4.1")
        );
        // Retired or unknown.
        assert_eq!(ts::name("1.2.840.10008.1.2.2"), None);
        assert_eq!(ts::name("1.2.3"), None);
        // Every syntax decoded here has a name, and each UID appears once.
        for uid in [
            ts::IMPLICIT_LE,
            ts::EXPLICIT_LE,
            ts::DEFLATED_LE,
            ts::RLE,
            ts::JPEG_BASELINE,
            ts::JPEG_EXTENDED,
            ts::JPEG_LOSSLESS,
            ts::JPEG_LOSSLESS_SV1,
            ts::JPEG_LS_LOSSLESS,
            ts::JPEG_LS_NEAR_LOSSLESS,
            ts::J2K_LOSSLESS,
            ts::J2K,
            ts::HTJ2K_LOSSLESS,
            ts::HTJ2K_LOSSLESS_RPCL,
            ts::HTJ2K,
        ] {
            assert!(ts::name(uid).is_some(), "{uid}");
        }
        let mut uids: Vec<&str> = ts::NAMES.iter().map(|(u, _)| *u).collect();
        uids.sort_unstable();
        uids.dedup();
        assert_eq!(uids.len(), ts::NAMES.len());
    }

    /// xorshift64*: a fixed sequence of mutations, without dependency.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        /// A number in `0..n` (`n` > 0).
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// `count` mutations of `bytes`, in turn: truncated (at lengths spread
    /// over the stream, then anywhere), bytes flipped, a marker segment
    /// duplicated in place, a segment length rewritten.
    fn mutations(bytes: &[u8], count: usize, rng: &mut Rng) -> Vec<Vec<u8>> {
        // Where a marker (0xFF then neither 0x00 nor 0xFF) starts.
        let markers: Vec<usize> = bytes
            .windows(2)
            .enumerate()
            .filter(|(_, w)| w[0] == 0xFF && w[1] != 0 && w[1] != 0xFF)
            .map(|(i, _)| i)
            .collect();
        let marker = |rng: &mut Rng| match markers.len() {
            0 => rng.below(bytes.len()),
            n => markers[rng.below(n)],
        };
        (0..count)
            .map(|i| {
                let mut m = bytes.to_vec();
                match i % 5 {
                    0 => m.truncate(bytes.len() * (i / 5) / count.div_ceil(5).max(1)),
                    1 => m.truncate(rng.below(bytes.len())),
                    2 => {
                        for _ in 0..=rng.below(4) {
                            let at = rng.below(m.len());
                            m[at] ^= (rng.below(255) + 1) as u8;
                        }
                    }
                    3 => {
                        let at = marker(rng);
                        let len = (2 + rng.below(64)).min(bytes.len() - at);
                        let copy = bytes[at..at + len].to_vec();
                        m.splice(at..at, copy);
                    }
                    _ => {
                        let at = marker(rng) + 2;
                        if at + 2 <= m.len() {
                            let v = rng.next().to_be_bytes();
                            m[at..at + 2].copy_from_slice(&v[..2]);
                        }
                    }
                }
                m
            })
            .collect()
    }

    /// Mutations per fixture: a few seconds in a debug build. A deeper run:
    /// `OXIDEVIEWER_MUTATIONS=2000 cargo test --release -p oxideviewer-core mutations_never_panic`.
    const MUTATIONS: usize = 30;

    #[test]
    fn mutations_never_panic() {
        let count = std::env::var("OXIDEVIEWER_MUTATIONS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(MUTATIONS);
        let eight = PixelModule {
            bits_allocated: 8,
            bits_stored: 8,
            high_bit: 7,
            ..phantom(false)
        };
        let fill = PixelModule {
            rows: 64,
            columns: 64,
            ..phantom(false)
        };
        let signed12 = PixelModule {
            bits_stored: 12,
            high_bit: 11,
            ..phantom(true)
        };
        let ybr_rct = PixelModule {
            photometric: Photometric::YbrRct,
            ..test_support::rgb()
        };
        let cases = [
            ("rle", fixture!("rle"), ts::RLE, phantom(false)),
            ("signed-rle", fixture!("signed-rle"), ts::RLE, phantom(true)),
            ("rgb-rle", fixture!("rgb-rle"), ts::RLE, test_support::rgb()),
            (
                "color-rle-ybr-full",
                fixture!("color-rle-ybr-full"),
                ts::RLE,
                chart(Photometric::YbrFull),
            ),
            (
                "jpeg-lossless",
                fixture!("jpeg-lossless"),
                ts::JPEG_LOSSLESS,
                phantom(false),
            ),
            (
                "signed-jpeg-lossless-sv1",
                fixture!("signed-jpeg-lossless-sv1"),
                ts::JPEG_LOSSLESS_SV1,
                phantom(true),
            ),
            (
                "jpeg-extended-8bit",
                fixture!("jpeg-extended-8bit"),
                ts::JPEG_EXTENDED,
                eight.clone(),
            ),
            (
                "jpeg-extended",
                fixture!("jpeg-extended"),
                ts::JPEG_EXTENDED,
                phantom(false),
            ),
            (
                "rgb-jpeg-rgb",
                fixture!("rgb-jpeg-rgb"),
                ts::JPEG_BASELINE,
                test_support::rgb(),
            ),
            (
                "color-jpeg-422",
                fixture!("color-jpeg-422"),
                ts::JPEG_BASELINE,
                chart(Photometric::YbrFull422),
            ),
            (
                "j2k-lossless",
                fixture!("j2k-lossless"),
                ts::J2K_LOSSLESS,
                phantom(false),
            ),
            (
                "signed-j2k-lossless",
                fixture!("signed-j2k-lossless"),
                ts::J2K_LOSSLESS,
                phantom(true),
            ),
            (
                "color-j2k-rct",
                fixture!("color-j2k-rct"),
                ts::J2K_LOSSLESS,
                chart(Photometric::YbrRct),
            ),
            (
                "color-j2k-ict",
                fixture!("color-j2k-ict"),
                ts::J2K,
                chart(Photometric::YbrIct),
            ),
            (
                "jpeg-ls",
                fixture!("jpeg-ls"),
                ts::JPEG_LS_LOSSLESS,
                phantom(false),
            ),
            (
                "jpeg-ls-near",
                fixture!("jpeg-ls-near"),
                ts::JPEG_LS_NEAR_LOSSLESS,
                phantom(false),
            ),
            (
                "rgb-jpeg-ls-ilv0",
                fixture!("rgb-jpeg-ls-ilv0"),
                ts::JPEG_LS_LOSSLESS,
                test_support::rgb(),
            ),
            (
                "rgb-jpeg-ls-ilv1",
                fixture!("rgb-jpeg-ls-ilv1"),
                ts::JPEG_LS_LOSSLESS,
                test_support::rgb(),
            ),
            (
                "rgb-jpeg-ls-ilv2",
                fixture!("rgb-jpeg-ls-ilv2"),
                ts::JPEG_LS_LOSSLESS,
                test_support::rgb(),
            ),
            (
                "seg-jpeg-ls",
                fixture!("seg-jpeg-ls"),
                ts::JPEG_LS_LOSSLESS,
                PixelModule {
                    rows: 64,
                    columns: 64,
                    ..eight
                },
            ),
            (
                "jpeg-ls-near-fill",
                fixture!("jpeg-ls-near-fill"),
                ts::JPEG_LS_NEAR_LOSSLESS,
                fill,
            ),
            (
                "signed-jpeg-ls",
                fixture!("signed-jpeg-ls"),
                ts::JPEG_LS_LOSSLESS,
                phantom(true),
            ),
            (
                "rgb-jpeg-ls-hp",
                fixture!("rgb-jpeg-ls-hp"),
                ts::JPEG_LS_LOSSLESS,
                test_support::rgb(),
            ),
            (
                "jpeg-extended-restart",
                fixture!("jpeg-extended-restart"),
                ts::JPEG_EXTENDED,
                phantom(false),
            ),
            (
                "signed-jpeg-extended",
                fixture!("signed-jpeg-extended"),
                ts::JPEG_EXTENDED,
                signed12,
            ),
            (
                "htj2k-lossless",
                fixture!("htj2k-lossless"),
                ts::HTJ2K_LOSSLESS,
                phantom(false),
            ),
            (
                "htj2k-lossless-rpcl",
                fixture!("htj2k-lossless-rpcl"),
                ts::HTJ2K_LOSSLESS_RPCL,
                phantom(false),
            ),
            ("htj2k", fixture!("htj2k"), ts::HTJ2K, phantom(false)),
            (
                "signed-htj2k-lossless",
                fixture!("signed-htj2k-lossless"),
                ts::HTJ2K_LOSSLESS,
                phantom(true),
            ),
            (
                "htj2k-tiles",
                fixture!("htj2k-tiles"),
                ts::HTJ2K_LOSSLESS,
                phantom(false),
            ),
            (
                "rgb-htj2k-lossless",
                fixture!("rgb-htj2k-lossless"),
                ts::HTJ2K_LOSSLESS,
                ybr_rct,
            ),
        ];
        let mut rng = Rng(0x0DD5_EED5_C0DE_C5EE);
        let mut panics = Vec::new();
        for (name, bytes, uid, pm) in &cases {
            for (i, m) in mutations(bytes, count, &mut rng).iter().enumerate() {
                let run = std::panic::catch_unwind(|| {
                    let _ = decode_frame(m, uid, pm, None);
                    if pm.samples_per_pixel == 1 {
                        let _ = decode_to_native(m, uid, pm);
                    }
                    let _ = headers::jpeg_frame_header(m);
                    let _ = headers::jpeg_ls_header(m);
                    let _ = headers::j2k_codestream_info(m);
                });
                if run.is_err() {
                    panics.push(format!("{name} #{i} ({} bytes)", m.len()));
                }
            }
        }
        assert!(panics.is_empty(), "panics: {panics:?}");
    }
}
