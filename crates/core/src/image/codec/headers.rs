//! Bounded readers of the headers of JPEG (ITU-T T.81), JPEG-LS (T.87) and
//! JPEG 2000 (T.800, T.814) streams, to choose and check a codec before
//! decoding. Each reader walks the marker segments of the header only,
//! checks the length of every segment against the bytes it holds and
//! never reads past them; a stream it cannot read is an error
//! (`DecodeError::Unsupported`), never a panic. No dependency.

use crate::image::DecodeError;

fn invalid(what: impl std::fmt::Display) -> DecodeError {
    DecodeError::Unsupported(what.to_string())
}

/// One component of a JPEG frame header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpegComponent {
    /// Component identifier `Ci`.
    pub id: u8,
    /// Sampling factors `Hi`, `Vi`.
    pub horizontal: u8,
    pub vertical: u8,
    /// Quantization table selector `Tqi` (JPEG-LS: 0).
    pub table: u8,
}

/// The frame header (SOFn, T.81 B.2.2) of a JPEG or JPEG-LS stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpegFrameHeader {
    /// `n` of SOFn: 0 baseline, 1 extended, 2 progressive, 3 lossless,
    /// 5–7 and 13–15 hierarchical, 9–11 arithmetic; 55 for JPEG-LS (SOF55).
    pub sof: u8,
    /// Sample precision `P` in bits.
    pub precision: u8,
    /// Number of lines `Y` (0: given later by a DNL segment).
    pub rows: u16,
    /// Samples per line `X`.
    pub columns: u16,
    pub components: Vec<JpegComponent>,
}

/// The preset coding parameters of a JPEG-LS stream (LSE type 1, T.87
/// C.2.4.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LsPreset {
    pub max_value: u16,
    pub t1: u16,
    pub t2: u16,
    pub t3: u16,
    pub reset: u16,
}

/// The header of a JPEG-LS stream up to its first scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JpegLsHeader {
    /// SOF55.
    pub frame: JpegFrameHeader,
    /// `NEAR` of the first scan: 0 lossless.
    pub near: u8,
    /// `ILV` of the first scan: 0 none (one component per scan), 1 line,
    /// 2 sample.
    pub interleave: u8,
    /// Point transform `Al` of the first scan.
    pub point_transform: u8,
    /// Components of the first scan `Ns`.
    pub scan_components: u8,
    /// LSE type 1, when present.
    pub preset: Option<LsPreset>,
    /// A mapping table (LSE type 2 or 3, or a scan selecting one).
    pub mapping_table: bool,
    /// Image dimensions given by an LSE type 4 (oversize image).
    pub oversize: bool,
    /// Restart interval of a DRI segment (2 to 4 bytes in JPEG-LS).
    pub restart_interval: Option<u32>,
    /// HP colour transformation of an APP8 `mrfx` segment (HP Labs,
    /// CharLS): 0 none, 1 to 3 HP1 to HP3.
    pub colour_transform: u8,
}

/// SOI, SOS, EOI, the DRI and LSE segments and SOF55 (T.81 B.1.1.3, T.87 C.1).
const SOI: u8 = 0xD8;
const SOS: u8 = 0xDA;
const EOI: u8 = 0xD9;
const DRI: u8 = 0xDD;
const LSE: u8 = 0xF8;
const SOF55: u8 = 0xF7;
const APP8: u8 = 0xE8;

/// Whether `marker` is a SOFn of T.81 (not DHT, JPG nor DAC).
fn is_dct_sof(marker: u8) -> bool {
    matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
}

/// Walks the marker segments of a JPEG or JPEG-LS stream from SOI up to
/// and including its first SOS, giving `visit` each marker and payload
/// (the bytes after the length field), until `visit` says it is done.
fn walk_jpeg<'a>(
    bytes: &'a [u8],
    mut visit: impl FnMut(u8, &'a [u8]) -> Result<bool, DecodeError>,
) -> Result<(), DecodeError> {
    if !bytes.starts_with(&[0xFF, SOI]) {
        return Err(invalid("JPEG without SOI"));
    }
    let truncated = || invalid("truncated JPEG header");
    let mut pos = 2;
    loop {
        if *bytes.get(pos).ok_or_else(truncated)? != 0xFF {
            return Err(invalid(format!("JPEG: no marker at byte {pos}")));
        }
        // Fill bytes: any number of 0xFF before a marker (T.81 B.1.1.2).
        while bytes.get(pos) == Some(&0xFF) {
            pos += 1;
        }
        let marker = *bytes.get(pos).ok_or_else(truncated)?;
        pos += 1;
        match marker {
            // TEM and RSTm stand alone.
            0x01 | 0xD0..=0xD7 => continue,
            0x00 | SOI | EOI => {
                return Err(invalid(format!(
                    "JPEG: marker {marker:02X} before the first scan"
                )));
            }
            _ => {}
        }
        let length = bytes
            .get(pos..pos + 2)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
            .ok_or_else(truncated)?;
        if length < 2 {
            return Err(invalid(format!(
                "JPEG: segment {marker:02X} of length {length}"
            )));
        }
        let payload = bytes.get(pos + 2..pos + length).ok_or_else(truncated)?;
        pos += length;
        if visit(marker, payload)? || marker == SOS {
            return Ok(());
        }
    }
}

/// A SOFn payload: `P`, `Y`, `X`, `Nf`, then 3 bytes per component.
fn frame_header(marker: u8, payload: &[u8]) -> Result<JpegFrameHeader, DecodeError> {
    let sof = if marker == SOF55 { 55 } else { marker - 0xC0 };
    let &[precision, y0, y1, x0, x1, count, ref rest @ ..] = payload else {
        return Err(invalid(format!(
            "JPEG: SOF{sof} of {} bytes",
            payload.len()
        )));
    };
    if count == 0 || rest.len() != 3 * usize::from(count) {
        return Err(invalid(format!(
            "JPEG: SOF{sof} of {count} components in {} bytes",
            payload.len()
        )));
    }
    Ok(JpegFrameHeader {
        sof,
        precision,
        rows: u16::from_be_bytes([y0, y1]),
        columns: u16::from_be_bytes([x0, x1]),
        components: rest
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[id, sampling, table]| JpegComponent {
                id,
                horizontal: sampling >> 4,
                vertical: sampling & 0x0F,
                table,
            })
            .collect(),
    })
}

/// The frame header of a JPEG or JPEG-LS stream: its first SOFn (SOF55
/// for JPEG-LS), which must come before the first scan. APPn, COM and
/// table segments are skipped.
pub fn jpeg_frame_header(bytes: &[u8]) -> Result<JpegFrameHeader, DecodeError> {
    let mut frame = None;
    walk_jpeg(bytes, |marker, payload| {
        if is_dct_sof(marker) || marker == SOF55 {
            frame = Some(frame_header(marker, payload)?);
            Ok(true)
        } else if marker == SOS {
            Err(invalid("JPEG: scan before the frame header"))
        } else {
            Ok(false)
        }
    })?;
    frame.ok_or_else(|| invalid("JPEG without frame header"))
}

/// The header of a JPEG-LS stream (T.87 C.2), from SOI to the first SOS
/// included: SOF55, the parameters of the first scan, LSE segments, DRI
/// and the APP8 `mrfx` colour transformation. A stream without SOF55
/// before its scan, or with a DCT frame header, is an error.
pub fn jpeg_ls_header(bytes: &[u8]) -> Result<JpegLsHeader, DecodeError> {
    let mut frame = None;
    let mut header = JpegLsHeader {
        frame: JpegFrameHeader {
            sof: 55,
            precision: 0,
            rows: 0,
            columns: 0,
            components: Vec::new(),
        },
        near: 0,
        interleave: 0,
        point_transform: 0,
        scan_components: 0,
        preset: None,
        mapping_table: false,
        oversize: false,
        restart_interval: None,
        colour_transform: 0,
    };
    let mut scanned = false;
    walk_jpeg(bytes, |marker, payload| {
        match marker {
            SOF55 => frame = Some(frame_header(marker, payload)?),
            m if is_dct_sof(m) => {
                return Err(invalid(format!("JPEG-LS: SOF{} frame", m - 0xC0)));
            }
            APP8 if payload.starts_with(b"mrfx") => {
                header.colour_transform = *payload
                    .get(4)
                    .ok_or_else(|| invalid("JPEG-LS: APP8 mrfx without transform"))?;
            }
            DRI => {
                if !(2..=4).contains(&payload.len()) {
                    return Err(invalid(format!("JPEG-LS: DRI of {} bytes", payload.len())));
                }
                header.restart_interval =
                    Some(payload.iter().fold(0u32, |v, &b| (v << 8) | u32::from(b)));
            }
            LSE => match payload {
                [1, rest @ ..] => {
                    let [m0, m1, a0, a1, b0, b1, c0, c1, r0, r1] = rest else {
                        return Err(invalid(format!(
                            "JPEG-LS: LSE 1 of {} bytes",
                            payload.len()
                        )));
                    };
                    header.preset = Some(LsPreset {
                        max_value: u16::from_be_bytes([*m0, *m1]),
                        t1: u16::from_be_bytes([*a0, *a1]),
                        t2: u16::from_be_bytes([*b0, *b1]),
                        t3: u16::from_be_bytes([*c0, *c1]),
                        reset: u16::from_be_bytes([*r0, *r1]),
                    });
                }
                [2 | 3, ..] => header.mapping_table = true,
                [4, wxy, rest @ ..] => {
                    if !(2..=4).contains(wxy) || rest.len() != 2 * usize::from(*wxy) {
                        return Err(invalid("JPEG-LS: LSE 4 of bad length"));
                    }
                    header.oversize = true;
                }
                _ => {
                    return Err(invalid(format!(
                        "JPEG-LS: LSE of type {}",
                        payload.first().copied().unwrap_or(0)
                    )));
                }
            },
            SOS => {
                if frame.is_none() {
                    return Err(invalid("JPEG-LS: scan before the frame header"));
                }
                let (&count, rest) = payload
                    .split_first()
                    .ok_or_else(|| invalid("JPEG-LS: empty SOS"))?;
                let selectors = 2 * usize::from(count);
                let &[near, interleave, transform] = rest.get(selectors..).unwrap_or(&[]) else {
                    return Err(invalid(format!(
                        "JPEG-LS: SOS of {count} components in {} bytes",
                        payload.len()
                    )));
                };
                if count == 0 || interleave > 2 {
                    return Err(invalid(format!(
                        "JPEG-LS: scan of {count} components, ILV {interleave}"
                    )));
                }
                header.mapping_table |= rest[..selectors].chunks(2).any(|c| c[1] != 0);
                header.scan_components = count;
                header.near = near;
                header.interleave = interleave;
                header.point_transform = transform & 0x0F;
                scanned = true;
            }
            _ => {}
        }
        Ok(false)
    })?;
    header.frame = frame.ok_or_else(|| invalid("JPEG-LS without SOF55"))?;
    if !scanned {
        return Err(invalid("JPEG-LS without scan"));
    }
    Ok(header)
}

/// One component of a JPEG 2000 image (SIZ, T.800 A.5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct J2kComponent {
    /// Bits per sample, 1 to 38.
    pub bit_depth: u8,
    pub signed: bool,
    /// Subsampling `XRsiz`, `YRsiz`.
    pub dx: u8,
    pub dy: u8,
}

/// The default coding style of a codestream (COD of the main header,
/// T.800 A.6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct J2kCod {
    /// 0 LRCP, 1 RLCP, 2 RPCL, 3 PCRL, 4 CPRL.
    pub progression: u8,
    pub layers: u16,
    /// Multiple component transform (RCT or ICT) asked for.
    pub mct: bool,
    /// Decomposition levels.
    pub levels: u8,
    /// Code-block style: bit 6 HT code-blocks, bits 6 and 7 mixed HT and
    /// Part 1 code-blocks (T.814 A.4).
    pub block_style: u8,
    /// 5/3 reversible wavelet (else 9/7 irreversible).
    pub reversible: bool,
}

/// What the main header of a JPEG 2000 codestream says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct J2kInfo {
    /// Capabilities `Rsiz`: bit 14 for Part 15 (HTJ2K).
    pub rsiz: u16,
    /// Image size: `Xsiz − XOsiz`, `Ysiz − YOsiz`.
    pub columns: u32,
    pub rows: u32,
    /// Tile size `XTsiz`, `YTsiz`, at most the image size.
    pub tile_columns: u32,
    pub tile_rows: u32,
    pub components: Vec<J2kComponent>,
    /// `Pcap` of a CAP segment (T.800 A.5.2), when present.
    pub capabilities: Option<u32>,
    /// COD of the main header, when present.
    pub cod: Option<J2kCod>,
}

/// Rsiz bit 14: Part 15 capabilities (T.814 A.2).
const RSIZ_PART15: u16 = 1 << 14;
/// Pcap bit of Part 15: bit `32 − 15` counted from the least significant.
const PCAP_PART15: u32 = 1 << (32 - 15);
/// Code-block style bit 6: HT code-blocks (T.814 A.4).
const HT_BLOCKS: u8 = 0x40;

impl J2kInfo {
    /// Whether the codestream is HTJ2K (Part 15): Rsiz bit 14, or Part 15
    /// in the CAP segment, or, when a writer gave neither, HT code-blocks in
    /// the COD of the main header (code-block style bit 6, T.814 A.4).
    pub fn is_ht(&self) -> bool {
        self.rsiz & RSIZ_PART15 != 0
            || self.capabilities.is_some_and(|p| p & PCAP_PART15 != 0)
            || self.cod.is_some_and(|cod| cod.block_style & HT_BLOCKS != 0)
    }
}

/// SOC, SIZ, CAP, COD, SOT, SOD, EOC (T.800 A.2).
const SOC: [u8; 2] = [0xFF, 0x4F];
const SIZ: u8 = 0x51;
const CAP: u8 = 0x50;
const COD: u8 = 0x52;
const SOT: u8 = 0x90;
const SOD: u8 = 0x93;
const EOC: u8 = 0xD9;

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The SIZ payload: Rsiz, 8 words of sizes and offsets, Csiz, then 3
/// bytes per component.
fn siz(payload: &[u8]) -> Result<J2kInfo, DecodeError> {
    let bad = || invalid(format!("JPEG 2000: SIZ of {} bytes", payload.len()));
    if payload.len() < 38 {
        return Err(bad());
    }
    let count = usize::from(u16::from_be_bytes([payload[34], payload[35]]));
    if count == 0 || payload.len() != 36 + 3 * count {
        return Err(bad());
    }
    let [x, y, x0, y0, tx, ty] = [0, 1, 2, 3, 4, 5].map(|i| be32(payload, 2 + 4 * i));
    if x <= x0 || y <= y0 || tx == 0 || ty == 0 {
        return Err(invalid(format!(
            "JPEG 2000: image {x}×{y} from ({x0}, {y0}), tiles {tx}×{ty}"
        )));
    }
    let (columns, rows) = (x - x0, y - y0);
    let mut components = Vec::with_capacity(count);
    for &[ssiz, dx, dy] in payload[36..].as_chunks::<3>().0 {
        if dx == 0 || dy == 0 || ssiz & 0x7F > 37 {
            return Err(invalid(format!(
                "JPEG 2000: component Ssiz {ssiz}, XRsiz {dx}, YRsiz {dy}"
            )));
        }
        components.push(J2kComponent {
            bit_depth: (ssiz & 0x7F) + 1,
            signed: ssiz & 0x80 != 0,
            dx,
            dy,
        });
    }
    Ok(J2kInfo {
        rsiz: u16::from_be_bytes([payload[0], payload[1]]),
        columns,
        rows,
        tile_columns: tx.min(columns),
        tile_rows: ty.min(rows),
        components,
        capabilities: None,
        cod: None,
    })
}

/// The COD payload: Scod, progression, layers, MCT, then SPcod: levels,
/// code-block width and height, style, transform (and precincts).
fn cod(payload: &[u8]) -> Result<J2kCod, DecodeError> {
    let &[
        _,
        progression,
        l0,
        l1,
        mct,
        levels,
        _,
        _,
        block_style,
        transform,
        ..,
    ] = payload
    else {
        return Err(invalid(format!(
            "JPEG 2000: COD of {} bytes",
            payload.len()
        )));
    };
    Ok(J2kCod {
        progression,
        layers: u16::from_be_bytes([l0, l1]),
        mct: mct == 1,
        levels,
        block_style,
        reversible: transform == 1,
    })
}

/// Where the codestream of a frame starts: at once for a bare codestream,
/// at its SOC and SIZ inside a JP2 file; `None` without either.
pub(super) fn j2k_codestream_start(bytes: &[u8]) -> Option<usize> {
    if bytes.starts_with(&SOC) {
        Some(0)
    } else {
        bytes.windows(4).position(|w| w == [0xFF, 0x4F, 0xFF, SIZ])
    }
}

/// The main header of a JPEG 2000 codestream (T.800 A.4), up to its first
/// SOT: SIZ (which must follow SOC), CAP and COD. A JP2 file is read from
/// its codestream. A main header that ends before a tile is an error.
pub fn j2k_codestream_info(bytes: &[u8]) -> Result<J2kInfo, DecodeError> {
    let start =
        j2k_codestream_start(bytes).ok_or_else(|| invalid("JPEG 2000 without codestream"))?;
    let truncated = || invalid("truncated JPEG 2000 main header");
    let mut info: Option<J2kInfo> = None;
    let mut pos = start + 2;
    loop {
        let marker = bytes.get(pos..pos + 2).ok_or_else(truncated)?;
        if marker[0] != 0xFF {
            return Err(invalid(format!("JPEG 2000: no marker at byte {pos}")));
        }
        let marker = marker[1];
        if marker == SOT {
            return info.ok_or_else(truncated);
        }
        if matches!(marker, SOD | EOC) || (info.is_none() && marker != SIZ) {
            return Err(invalid(format!(
                "JPEG 2000: marker FF{marker:02X} in the main header"
            )));
        }
        let length = bytes
            .get(pos + 2..pos + 4)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
            .ok_or_else(truncated)?;
        if length < 2 {
            return Err(invalid(format!(
                "JPEG 2000: segment FF{marker:02X} of length {length}"
            )));
        }
        let payload = bytes.get(pos + 4..pos + 2 + length).ok_or_else(truncated)?;
        pos += 2 + length;
        match (marker, info.as_mut()) {
            (SIZ, None) => info = Some(siz(payload)?),
            (SIZ, Some(_)) => return Err(invalid("JPEG 2000: two SIZ segments")),
            (CAP, Some(info)) => {
                let pcap = payload.get(..4).ok_or_else(truncated)?;
                info.capabilities = Some(be32(pcap, 0));
            }
            (COD, Some(info)) if info.cod.is_none() => info.cod = Some(cod(payload)?),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::fixture;
    use super::*;

    fn component(id: u8, horizontal: u8, vertical: u8, table: u8) -> JpegComponent {
        JpegComponent {
            id,
            horizontal,
            vertical,
            table,
        }
    }

    #[test]
    fn jpeg_frame_header_of_each_fixture() {
        let grey = vec![component(1, 1, 1, 0)];
        for (name, bytes, sof, precision, (columns, rows), components) in [
            (
                "jpeg-lossless",
                fixture!("jpeg-lossless"),
                3,
                16,
                (256, 256),
                grey.clone(),
            ),
            (
                "jpeg-lossless-sv1",
                fixture!("jpeg-lossless-sv1"),
                3,
                16,
                (256, 256),
                grey.clone(),
            ),
            (
                "jpeg-extended",
                fixture!("jpeg-extended"),
                1,
                12,
                (256, 256),
                grey.clone(),
            ),
            (
                "jpeg-extended-restart",
                fixture!("jpeg-extended-restart"),
                1,
                12,
                (256, 256),
                grey.clone(),
            ),
            (
                "signed-jpeg-extended",
                fixture!("signed-jpeg-extended"),
                1,
                12,
                (256, 256),
                grey.clone(),
            ),
            (
                "jpeg-extended-8bit",
                fixture!("jpeg-extended-8bit"),
                1,
                8,
                (256, 256),
                grey.clone(),
            ),
            (
                "rgb-jpeg-rgb",
                fixture!("rgb-jpeg-rgb"),
                0,
                8,
                (32, 16),
                vec![
                    component(b'R', 1, 1, 0),
                    component(b'G', 1, 1, 0),
                    component(b'B', 1, 1, 0),
                ],
            ),
            (
                "color-jpeg-422",
                fixture!("color-jpeg-422"),
                0,
                8,
                (128, 128),
                vec![
                    component(1, 2, 1, 0),
                    component(2, 1, 1, 1),
                    component(3, 1, 1, 1),
                ],
            ),
            // JPEG-LS: SOF55, same layout.
            (
                "jpeg-ls",
                fixture!("jpeg-ls"),
                55,
                12,
                (256, 256),
                grey.clone(),
            ),
        ] {
            let header = jpeg_frame_header(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(header.sof, sof, "{name}");
            assert_eq!(header.precision, precision, "{name}");
            assert_eq!((header.columns, header.rows), (columns, rows), "{name}");
            assert_eq!(header.components, components, "{name}");
        }
        // Not a JPEG.
        assert!(jpeg_frame_header(fixture!("j2k-lossless")).is_err());
        assert!(jpeg_frame_header(fixture!("rle")).is_err());
    }

    #[test]
    fn jpeg_ls_header_reads_near_and_ilv() {
        for (name, bytes, near, interleave, scan_components, (columns, rows), precision) in [
            ("jpeg-ls", fixture!("jpeg-ls"), 0, 0, 1, (256, 256), 12),
            (
                "jpeg-ls-near",
                fixture!("jpeg-ls-near"),
                2,
                0,
                1,
                (256, 256),
                12,
            ),
            (
                "jpeg-ls-near-fill",
                fixture!("jpeg-ls-near-fill"),
                2,
                0,
                1,
                (64, 64),
                12,
            ),
            (
                "signed-jpeg-ls",
                fixture!("signed-jpeg-ls"),
                0,
                0,
                1,
                (256, 256),
                16,
            ),
            (
                "rgb-jpeg-ls-ilv0",
                fixture!("rgb-jpeg-ls-ilv0"),
                0,
                0,
                1,
                (32, 16),
                8,
            ),
            (
                "rgb-jpeg-ls-ilv1",
                fixture!("rgb-jpeg-ls-ilv1"),
                0,
                1,
                3,
                (32, 16),
                8,
            ),
            (
                "rgb-jpeg-ls-ilv2",
                fixture!("rgb-jpeg-ls-ilv2"),
                0,
                2,
                3,
                (32, 16),
                8,
            ),
            (
                "rgb-jpeg-ls-hp",
                fixture!("rgb-jpeg-ls-hp"),
                0,
                2,
                3,
                (32, 16),
                8,
            ),
        ] {
            let header = jpeg_ls_header(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(header.frame.sof, 55, "{name}");
            assert_eq!(header.near, near, "{name}");
            assert_eq!(header.interleave, interleave, "{name}");
            assert_eq!(header.scan_components, scan_components, "{name}");
            assert_eq!(
                (header.frame.columns, header.frame.rows),
                (columns, rows),
                "{name}"
            );
            assert_eq!(header.frame.precision, precision, "{name}");
            assert_eq!(header.point_transform, 0, "{name}");
            assert!(!header.mapping_table && !header.oversize, "{name}");
            assert_eq!(header.restart_interval, None, "{name}");
            let transform = if name == "rgb-jpeg-ls-hp" { 1 } else { 0 };
            assert_eq!(header.colour_transform, transform, "{name}");
            let preset = (name == "signed-jpeg-ls").then_some(LsPreset {
                max_value: 65535,
                t1: 18,
                t2: 67,
                t3: 276,
                reset: 64,
            });
            assert_eq!(header.preset, preset, "{name}");
        }
        // A DCT JPEG is not JPEG-LS.
        assert!(jpeg_ls_header(fixture!("jpeg-extended")).is_err());
    }

    #[test]
    fn jpeg_ls_header_reads_restart_and_lse_kinds() {
        // SOI, DRI of 3 bytes (JPEG-LS allows 2 to 4), LSE 2 (mapping
        // table), SOF55 8 × 4 one component, SOS NEAR 3 ILV 0.
        let stream = [
            0xFF, 0xD8, 0xFF, 0xDD, 0, 5, 0, 1, 2, 0xFF, 0xF8, 0, 6, 2, 1, 1, 0, 0xFF, 0xF7, 0, 11,
            8, 0, 4, 0, 8, 1, 1, 0x11, 0, 0xFF, 0xDA, 0, 8, 1, 1, 0, 3, 0, 0,
        ];
        let header = jpeg_ls_header(&stream).unwrap();
        assert_eq!(header.restart_interval, Some(0x102));
        assert!(header.mapping_table);
        assert_eq!(header.near, 3);
        assert_eq!((header.frame.columns, header.frame.rows), (8, 4));
        // LSE 4: oversize dimensions.
        let mut oversize = stream.to_vec();
        oversize.splice(9..17, [0xFF, 0xF8, 0, 8, 4, 2, 0, 4, 0, 8]);
        assert!(jpeg_ls_header(&oversize).unwrap().oversize);
        // ILV 3 does not exist.
        let mut bad = stream.to_vec();
        let ilv = bad.len() - 2;
        bad[ilv] = 3;
        assert!(jpeg_ls_header(&bad).is_err());
    }

    #[test]
    fn j2k_codestream_info_tells_ht_from_part1() {
        for (name, bytes, ht, (columns, rows), tile, depth, signed, components, reversible) in [
            (
                "j2k-lossless",
                fixture!("j2k-lossless"),
                false,
                (256, 256),
                256,
                16,
                false,
                1,
                true,
            ),
            (
                "signed-j2k-lossless",
                fixture!("signed-j2k-lossless"),
                false,
                (256, 256),
                256,
                16,
                true,
                1,
                true,
            ),
            (
                "color-j2k-ict",
                fixture!("color-j2k-ict"),
                false,
                (128, 128),
                128,
                8,
                false,
                3,
                false,
            ),
            (
                "htj2k-lossless",
                fixture!("htj2k-lossless"),
                true,
                (256, 256),
                256,
                12,
                false,
                1,
                true,
            ),
            (
                "htj2k-lossless-rpcl",
                fixture!("htj2k-lossless-rpcl"),
                true,
                (256, 256),
                256,
                12,
                false,
                1,
                true,
            ),
            (
                "htj2k",
                fixture!("htj2k"),
                true,
                (256, 256),
                256,
                12,
                false,
                1,
                false,
            ),
            (
                "htj2k-tiles",
                fixture!("htj2k-tiles"),
                true,
                (256, 256),
                100,
                12,
                false,
                1,
                true,
            ),
            (
                "signed-htj2k-lossless",
                fixture!("signed-htj2k-lossless"),
                true,
                (256, 256),
                256,
                16,
                true,
                1,
                true,
            ),
            (
                "rgb-htj2k-lossless",
                fixture!("rgb-htj2k-lossless"),
                true,
                (32, 16),
                32,
                8,
                false,
                3,
                true,
            ),
        ] {
            let info = j2k_codestream_info(bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(info.is_ht(), ht, "{name}");
            assert_eq!(info.rsiz & 0x4000 != 0, ht, "{name}");
            assert_eq!(info.capabilities.is_some(), ht, "{name}");
            assert_eq!((info.columns, info.rows), (columns, rows), "{name}");
            assert_eq!(info.tile_columns, tile.min(columns), "{name}");
            assert_eq!(info.components.len(), components, "{name}");
            for c in &info.components {
                assert_eq!(
                    (c.bit_depth, c.signed, c.dx, c.dy),
                    (depth, signed, 1, 1),
                    "{name}"
                );
            }
            let cod = info.cod.unwrap();
            assert_eq!(cod.reversible, reversible, "{name}");
            // HT code-blocks (T.814 A.4): bit 6 of the code-block style.
            assert_eq!(cod.block_style & 0x40 != 0, ht, "{name}");
        }
        let info = j2k_codestream_info(fixture!("htj2k-lossless-rpcl")).unwrap();
        assert_eq!(info.cod.unwrap().progression, 2, "RPCL");
        assert_eq!(
            j2k_codestream_info(fixture!("htj2k-tiles"))
                .unwrap()
                .cod
                .unwrap()
                .levels,
            3
        );
        assert!(
            j2k_codestream_info(fixture!("color-j2k-rct"))
                .unwrap()
                .cod
                .unwrap()
                .mct
        );
        assert!(
            !j2k_codestream_info(fixture!("color-j2k-ybr-full"))
                .unwrap()
                .cod
                .unwrap()
                .mct
        );
        // Not JPEG 2000.
        assert!(j2k_codestream_info(fixture!("jpeg-lossless")).is_err());
    }

    #[test]
    fn j2k_codestream_info_finds_the_codestream_of_a_jp2_file() {
        let mut jp2 = b"\0\0\0\x0cjP  \r\n\x87\n\0\0\0\x2djp2c".to_vec();
        jp2.extend_from_slice(fixture!("htj2k-lossless"));
        assert!(j2k_codestream_info(&jp2).unwrap().is_ht());
    }

    /// Every stream the header readers accept.
    fn streams() -> Vec<(&'static str, &'static [u8])> {
        vec![
            ("jpeg-lossless", fixture!("jpeg-lossless")),
            ("jpeg-extended-restart", fixture!("jpeg-extended-restart")),
            ("color-jpeg-422", fixture!("color-jpeg-422")),
            ("rgb-jpeg-rgb", fixture!("rgb-jpeg-rgb")),
            ("jpeg-ls", fixture!("jpeg-ls")),
            ("signed-jpeg-ls", fixture!("signed-jpeg-ls")),
            ("rgb-jpeg-ls-hp", fixture!("rgb-jpeg-ls-hp")),
            ("j2k-lossless", fixture!("j2k-lossless")),
            ("color-j2k-rct", fixture!("color-j2k-rct")),
            ("htj2k-lossless-rpcl", fixture!("htj2k-lossless-rpcl")),
            ("rgb-htj2k-lossless", fixture!("rgb-htj2k-lossless")),
        ]
    }

    /// The first byte after the first `[0xFF, marker]` segment of a JPEG
    /// stream whose marker is one of `markers`.
    fn segment_end(bytes: &[u8], markers: &[u8]) -> usize {
        let p = bytes
            .windows(2)
            .position(|w| w[0] == 0xFF && markers.contains(&w[1]))
            .unwrap();
        p + 2 + usize::from(u16::from_be_bytes([bytes[p + 2], bytes[p + 3]]))
    }

    #[test]
    fn headers_of_truncated_streams_are_errors() {
        for (name, bytes) in streams() {
            let jpeg = bytes[1] == 0xD8;
            let ls = jpeg && jpeg_ls_header(bytes).is_ok();
            // The header ends after the SOS segment (JPEG) or the SOT marker
            // (JPEG 2000); the frame header after the SOF segment.
            let end = if jpeg {
                segment_end(bytes, &[0xDA])
            } else {
                bytes.windows(2).position(|w| w == [0xFF, 0x90]).unwrap() + 2
            };
            let frame_end = if jpeg {
                segment_end(bytes, &[0xC0, 0xC1, 0xC3, 0xF7])
            } else {
                end
            };
            for len in 0..end {
                let cut = &bytes[..len];
                if jpeg {
                    assert_eq!(
                        jpeg_frame_header(cut).is_ok(),
                        len >= frame_end,
                        "{name} at {len}"
                    );
                    if ls {
                        assert!(jpeg_ls_header(cut).is_err(), "{name} at {len}");
                    }
                } else {
                    assert!(j2k_codestream_info(cut).is_err(), "{name} at {len}");
                }
            }
            // The whole header is enough.
            let header = &bytes[..end];
            if jpeg {
                assert!(jpeg_frame_header(header).is_ok(), "{name}");
                assert_eq!(jpeg_ls_header(header).is_ok(), ls, "{name}");
            } else {
                assert!(j2k_codestream_info(header).is_ok(), "{name}");
            }
        }
    }

    #[test]
    fn segments_of_bad_length_are_errors() {
        // A segment shorter than its length field, or of length 0 or 1.
        for length in [0u8, 1] {
            assert!(jpeg_frame_header(&[0xFF, 0xD8, 0xFF, 0xE0, 0, length, 0xFF, 0xC0]).is_err());
            assert!(j2k_codestream_info(&[0xFF, 0x4F, 0xFF, 0x51, 0, length]).is_err());
        }
        // A SOF whose length disagrees with its component count.
        let mut sof = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0, 14, 8, 0, 4, 0, 4, 1, 1, 0x11, 0, 2, 0x11, 0,
        ];
        assert!(jpeg_frame_header(&sof).is_err());
        sof[5] = 11;
        sof.truncate(15);
        assert_eq!(jpeg_frame_header(&sof).unwrap().components.len(), 1);
        // A SIZ whose length disagrees with Csiz.
        let mut siz = fixture!("j2k-lossless")[..60].to_vec();
        siz[5] += 3;
        assert!(j2k_codestream_info(&siz).is_err());
        // A scan before any frame header.
        assert!(jpeg_frame_header(&[0xFF, 0xD8, 0xFF, 0xDA, 0, 8, 1, 1, 0, 0, 63, 0]).is_err());
    }
}
