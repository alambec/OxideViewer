//! Palette Color Lookup Table of an image (PS3.3 C.7.6.3.1.5–6, C.7.9):
//! what turns the indices of a `PALETTE COLOR` image into RGB.
//!
//! The table is read from a dataset (`ColorPalette::from_dataset`), from
//! WADO-RS metadata (`palette_source`: inline, or `BulkDataURI`s to fetch,
//! then `ColorPalette::from_bulk`), plain or segmented (discrete, linear and
//! indirect segments), 8 or 16 bits per entry, at most 65 536 entries. Its
//! entries are kept as 8-bit RGB (`(v + 128) / 257` for a 16-bit table, as
//! the tests compare with pydicom). A pixel below the First Mapped Value
//! takes the first entry, one beyond the last entry the last one (PS3.3
//! C.7.6.3.1.5). Nothing read from the data can make it panic.

use std::sync::Arc;

use dicom_core::value::{PrimitiveValue, Value};
use dicom_core::{DataElement, Tag, VR};
use dicom_object::InMemDicomObject;

use super::{DecodeError, ImageFrame, PixelData};
use crate::json::DicomJson;

/// Red, green and blue (descriptor, data, segmented data) tags.
pub const CHANNELS: [(Tag, Tag, Tag); 3] = [
    (
        Tag(0x0028, 0x1101),
        Tag(0x0028, 0x1201),
        Tag(0x0028, 0x1221),
    ),
    (
        Tag(0x0028, 0x1102),
        Tag(0x0028, 0x1202),
        Tag(0x0028, 0x1222),
    ),
    (
        Tag(0x0028, 0x1103),
        Tag(0x0028, 0x1203),
        Tag(0x0028, 0x1223),
    ),
];
/// Palette Color Lookup Table UID (0028,1199).
pub const PALETTE_UID: Tag = Tag(0x0028, 0x1199);
/// Most entries a descriptor can declare (0 means 65 536).
pub const MAX_ENTRIES: usize = 65_536;
/// Nested indirect segments followed at most.
const MAX_INDIRECT_DEPTH: u8 = 4;
/// Segments expanded at most, indirect copies included: a table whose
/// indirect segments refer to each other stops there.
const MAX_SEGMENT_STEPS: usize = 1 << 20;

/// Why a palette cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("table de couleurs : {0}")]
pub struct PaletteError(pub String);

fn invalid(what: impl Into<String>) -> PaletteError {
    PaletteError(what.into())
}

/// One channel's descriptor (PS3.3 C.7.6.3.1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    pub entries: usize,
    /// First input value mapped (signed for signed pixels).
    pub first_mapped: i32,
    /// 8 or 16.
    pub bits: u8,
}

impl Descriptor {
    /// From the three values of the attribute; `signed` when the VR is SS
    /// or the pixels are signed (a US value above 32 767 is then negative).
    pub fn new(values: &[i64], signed: bool) -> Result<Descriptor, PaletteError> {
        let &[entries, first, bits] = values else {
            return Err(invalid(format!("descripteur de {} valeurs", values.len())));
        };
        let entries = match entries {
            0 => MAX_ENTRIES,
            1..=65_535 => entries as usize,
            other => return Err(invalid(format!("{other} entrées"))),
        };
        let first_mapped = match first {
            32_768..=65_535 if signed => (first - 65_536) as i32,
            -32_768..=65_535 => first as i32,
            other => return Err(invalid(format!("première valeur {other}"))),
        };
        let bits = match bits {
            8 => 8,
            16 => 16,
            other => return Err(invalid(format!("{other} bits par entrée"))),
        };
        Ok(Descriptor {
            entries,
            first_mapped,
            bits,
        })
    }
}

/// Entries of a plain table from its 16-bit words (`is_bytes`: the data is
/// `OB`, one byte per entry). 16-bit tables are one entry per word. 8-bit
/// tables come in two layouts: one entry per word, value in the low byte
/// (what pydicom's `apply_color_lut` reads, 2 × entries bytes), or two
/// entries per word, the first in the low byte (entries bytes).
pub fn plain(words: Vec<u16>, is_bytes: bool, entries: usize, bits: u8) -> Option<Vec<u16>> {
    if bits == 16 {
        return (words.len() >= entries).then(|| words[..entries].to_vec());
    }
    let packed: Vec<u16> = if is_bytes {
        words
    } else if words.len() >= entries {
        words.into_iter().map(|w| w & 0xFF).collect()
    } else {
        words.into_iter().flat_map(|w| [w & 0xFF, w >> 8]).collect()
    };
    (packed.len() >= entries).then(|| packed[..entries].to_vec())
}

/// Expands segmented data (PS3.3 C.7.9.2) to `entries` entries: discrete
/// (0), linear (1, rounded half to even as pydicom) and indirect (2: `n`
/// segments copied from a word offset, least significant word first, as
/// pydicom reads it) segments.
pub fn segmented(words: &[u16], entries: usize) -> Result<Vec<u16>, PaletteError> {
    let mut out = Vec::with_capacity(entries.min(MAX_ENTRIES));
    let mut steps = MAX_SEGMENT_STEPS;
    expand(
        words,
        0,
        None,
        entries,
        MAX_INDIRECT_DEPTH,
        &mut steps,
        &mut out,
    )?;
    if out.len() < entries {
        return Err(invalid(format!(
            "{} entrées segmentées sur {entries}",
            out.len()
        )));
    }
    out.truncate(entries);
    Ok(out)
}

fn expand(
    words: &[u16],
    start: usize,
    segments: Option<usize>,
    entries: usize,
    depth: u8,
    steps: &mut usize,
    out: &mut Vec<u16>,
) -> Result<(), PaletteError> {
    let truncated = || invalid("segment tronqué");
    let mut i = start;
    let mut done = 0;
    while i + 1 < words.len() && out.len() < entries && segments.is_none_or(|n| done < n) {
        *steps = steps
            .checked_sub(1)
            .ok_or_else(|| invalid("trop de segments"))?;
        let (op, n) = (words[i], usize::from(words[i + 1]));
        i += 2;
        match op {
            0 => {
                let values = words.get(i..i + n).ok_or_else(truncated)?;
                out.extend_from_slice(values);
                i += n;
            }
            1 => {
                let y1 = f64::from(*words.get(i).ok_or_else(truncated)?);
                i += 1;
                let y0 = f64::from(
                    *out.last()
                        .ok_or_else(|| invalid("segment linéaire en premier"))?,
                );
                let room = entries.saturating_sub(out.len()).min(n);
                out.extend(
                    (1..=room)
                        .map(|k| (y0 + (y1 - y0) * k as f64 / n as f64).round_ties_even() as u16),
                );
            }
            2 => {
                if out.is_empty() {
                    return Err(invalid("segment indirect en premier"));
                }
                let low = usize::from(*words.get(i).ok_or_else(truncated)?);
                let high = usize::from(*words.get(i + 1).ok_or_else(truncated)?);
                i += 2;
                let offset = high << 16 | low;
                if offset >= words.len() {
                    return Err(invalid(format!("segment indirect vers {offset}")));
                }
                let depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| invalid("segments indirects trop imbriqués"))?;
                expand(words, offset, Some(n), entries, depth, steps, out)?;
            }
            other => return Err(invalid(format!("segment de type {other}"))),
        }
        done += 1;
    }
    Ok(())
}

/// A palette ready to apply: 8-bit RGB entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorPalette {
    pub first_mapped: i32,
    /// Entries × 3 bytes.
    pub rgb: Vec<u8>,
}

/// A table entry of `bits` bits as 8 bits.
fn to_8_bits(v: u16, bits: u8) -> u8 {
    if bits == 16 {
        ((u32::from(v) + 128) / 257) as u8
    } else {
        v.min(255) as u8
    }
}

impl ColorPalette {
    /// From the expanded entries of each channel and their descriptors.
    pub fn from_tables(
        descriptors: &[Descriptor; 3],
        tables: [Vec<u16>; 3],
    ) -> Result<ColorPalette, PaletteError> {
        let entries = descriptors[0].entries;
        if descriptors.iter().any(|d| d.entries != entries)
            || tables.iter().any(|t| t.len() != entries)
        {
            return Err(invalid("canaux de longueurs différentes"));
        }
        if descriptors
            .iter()
            .any(|d| d.first_mapped != descriptors[0].first_mapped)
        {
            return Err(invalid("canaux de premières valeurs différentes"));
        }
        let rgb = (0..entries)
            .flat_map(|k| (0..3).map(move |c| (c, k)))
            .map(|(c, k)| to_8_bits(tables[c][k], descriptors[c].bits))
            .collect();
        Ok(ColorPalette {
            first_mapped: descriptors[0].first_mapped,
            rgb,
        })
    }

    /// From each channel's data as stored (little-endian words, or bytes for
    /// `OB`), plain or segmented, e.g. fetched from `BulkDataURI`s.
    pub fn from_bulk(
        descriptors: &[Descriptor; 3],
        data: [(Vec<u8>, bool); 3],
        segmented_data: bool,
    ) -> Result<ColorPalette, PaletteError> {
        let mut tables: [Vec<u16>; 3] = Default::default();
        for (c, (bytes, is_bytes)) in data.into_iter().enumerate() {
            tables[c] = channel_table(&bytes, is_bytes, &descriptors[c], segmented_data)?;
        }
        ColorPalette::from_tables(descriptors, tables)
    }

    /// The palette of a dataset: `Ok(None)` when it has none. `signed`: the
    /// pixels are signed (First Mapped Value read signed).
    pub fn from_dataset(
        obj: &InMemDicomObject,
        signed: bool,
    ) -> Result<Option<ColorPalette>, PaletteError> {
        let Some(channels) = dataset_channels(obj, signed)? else {
            return Ok(None);
        };
        let mut tables: [Vec<u16>; 3] = Default::default();
        let mut descriptors = [channels[0].0; 3];
        for (c, (descriptor, table)) in channels.into_iter().enumerate() {
            descriptors[c] = descriptor;
            tables[c] = table;
        }
        ColorPalette::from_tables(&descriptors, tables).map(Some)
    }

    pub fn len(&self) -> usize {
        self.rgb.len() / 3
    }

    pub fn is_empty(&self) -> bool {
        self.rgb.is_empty()
    }

    /// Entry of pixel value `value`, clamped to the table.
    pub fn entry(&self, value: i64) -> [u8; 3] {
        let last = self.len().saturating_sub(1) as i64;
        let k = (value - i64::from(self.first_mapped)).clamp(0, last) as usize * 3;
        [self.rgb[k], self.rgb[k + 1], self.rgb[k + 2]]
    }

    /// The RGB frame of a frame of indices (`U8`, `U16` or `I16`).
    pub fn apply(&self, frame: &ImageFrame) -> Result<ImageFrame, DecodeError> {
        if self.is_empty() {
            return Err(DecodeError::Unsupported("table de couleurs vide".into()));
        }
        fn map<T: Copy + Into<i64>>(p: &ColorPalette, v: &[T]) -> Vec<u8> {
            v.iter().flat_map(|&x| p.entry(x.into())).collect()
        }
        let rgb = match &frame.data {
            PixelData::U8(v) => map(self, v),
            PixelData::U16(v) => map(self, v),
            PixelData::I16(v) => map(self, v),
            _ => {
                return Err(DecodeError::Unsupported(
                    "indices de palette de plus de 16 bits".into(),
                ));
            }
        };
        Ok(ImageFrame {
            width: frame.width,
            height: frame.height,
            data: PixelData::Rgb8(rgb),
        })
    }
}

/// Little-endian bytes → 16-bit words (`is_bytes`: one word per byte).
fn words_of(bytes: &[u8], is_bytes: bool) -> Vec<u16> {
    if is_bytes {
        bytes.iter().map(|&b| u16::from(b)).collect()
    } else {
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&w| u16::from_le_bytes(w))
            .collect()
    }
}

fn channel_table(
    bytes: &[u8],
    is_bytes: bool,
    descriptor: &Descriptor,
    segmented_data: bool,
) -> Result<Vec<u16>, PaletteError> {
    let words = words_of(bytes, is_bytes);
    if segmented_data {
        segmented(&words, descriptor.entries)
    } else {
        plain(words, is_bytes, descriptor.entries, descriptor.bits).ok_or_else(|| {
            invalid(format!(
                "{} octets pour {} entrées",
                bytes.len(),
                descriptor.entries
            ))
        })
    }
}

/// The data of an element as 16-bit words, or as bytes when stored as `OB`.
fn raw(element: &DataElement<InMemDicomObject>) -> Option<(Vec<u16>, bool)> {
    match element.value() {
        Value::Primitive(PrimitiveValue::U16(v)) => Some((v.to_vec(), false)),
        Value::Primitive(PrimitiveValue::U8(v)) => {
            Some((v.iter().map(|&b| u16::from(b)).collect(), true))
        }
        _ => None,
    }
}

/// One channel of a palette: its descriptor and its expanded entries.
pub type Channel = (Descriptor, Vec<u16>);

/// Each channel of a dataset's palette, expanded with its descriptor;
/// `Ok(None)` when it has no palette.
pub fn dataset_channels(
    obj: &InMemDicomObject,
    signed: bool,
) -> Result<Option<[Channel; 3]>, PaletteError> {
    if CHANNELS.iter().all(|(d, _, _)| obj.element(*d).is_err()) {
        return Ok(None);
    }
    let mut out: Vec<Channel> = Vec::with_capacity(3);
    for (descriptor, data, seg) in CHANNELS {
        let element = obj
            .element(descriptor)
            .map_err(|_| invalid("descripteur absent"))?;
        let values = element
            .to_multi_int::<i64>()
            .map_err(|_| invalid("descripteur illisible"))?;
        let d = Descriptor::new(&values, signed || element.vr() == VR::SS)?;
        let table = if let Ok(element) = obj.element(seg) {
            let (words, _) = raw(element).ok_or_else(|| invalid("données segmentées"))?;
            segmented(&words, d.entries)?
        } else {
            let (words, is_bytes) = obj
                .element(data)
                .ok()
                .and_then(raw)
                .ok_or_else(|| invalid("données absentes"))?;
            plain(words, is_bytes, d.entries, d.bits)
                .ok_or_else(|| invalid("données plus courtes que le descripteur"))?
        };
        out.push((d, table));
    }
    let [r, g, b]: [Channel; 3] = out.try_into().map_err(|_| invalid("canaux"))?;
    Ok(Some([r, g, b]))
}

/// Where the palette of an instance is, as its WADO-RS metadata say.
#[derive(Debug, Clone, PartialEq)]
pub enum PaletteSource {
    /// Not a `PALETTE COLOR` image.
    None,
    /// Read from the metadata (`InlineBinary`).
    Inline(Arc<ColorPalette>),
    /// To fetch from the server first.
    Bulk(PaletteBulk),
    /// Unusable: the reason, said in the cell.
    Invalid(String),
}

/// A palette whose data the metadata only give as `BulkDataURI`s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteBulk {
    pub descriptors: [Descriptor; 3],
    /// One URI per channel, and whether its data is `OB` (bytes).
    pub uris: [(String, bool); 3],
    pub segmented: bool,
}

impl PaletteBulk {
    /// Builds the palette from the data fetched at `uris`, in their order.
    pub fn palette(&self, data: [Vec<u8>; 3]) -> Result<ColorPalette, PaletteError> {
        let [r, g, b] = data;
        ColorPalette::from_bulk(
            &self.descriptors,
            [
                (r, self.uris[0].1),
                (g, self.uris[1].1),
                (b, self.uris[2].1),
            ],
            self.segmented,
        )
    }
}

/// The palette of an instance from its metadata. `signed`: Pixel
/// Representation 1.
pub fn palette_source(ds: &DicomJson, signed: bool) -> PaletteSource {
    match read_source(ds, signed) {
        Ok(source) => source,
        Err(e) => PaletteSource::Invalid(e.to_string()),
    }
}

fn read_source(ds: &DicomJson, signed: bool) -> Result<PaletteSource, PaletteError> {
    let mut descriptors = Vec::with_capacity(3);
    for (descriptor, _, _) in CHANNELS {
        let values: Vec<i64> = ds.f64s(descriptor).iter().map(|&v| v as i64).collect();
        if values.is_empty() {
            return Err(invalid("descripteur absent"));
        }
        let signed = signed || ds.vr(descriptor) == Some("SS");
        descriptors.push(Descriptor::new(&values, signed)?);
    }
    let descriptors: [Descriptor; 3] = descriptors
        .try_into()
        .map_err(|_| invalid("descripteurs"))?;
    let segmented_data = ds.vr(CHANNELS[0].2).is_some();
    let data_tag = |c: usize| {
        if segmented_data {
            CHANNELS[c].2
        } else {
            CHANNELS[c].1
        }
    };
    let is_bytes = |c: usize| ds.vr(data_tag(c)) == Some("OB");
    // All inline, or all to fetch.
    if (0..3).all(|c| ds.bulk_data_uri(data_tag(c)).is_some()) {
        let uri = |c: usize| {
            (
                ds.bulk_data_uri(data_tag(c)).unwrap_or_default().to_owned(),
                is_bytes(c),
            )
        };
        return Ok(PaletteSource::Bulk(PaletteBulk {
            descriptors,
            uris: [uri(0), uri(1), uri(2)],
            segmented: segmented_data,
        }));
    }
    let mut data: [(Vec<u8>, bool); 3] = Default::default();
    for (c, slot) in data.iter_mut().enumerate() {
        let tag = data_tag(c);
        let bytes = match ds.inline_binary(tag) {
            Some(bytes) => bytes,
            // Some servers write the words as numbers.
            None => {
                let values = ds.f64s(tag);
                if values.is_empty() {
                    return Err(invalid("données absentes"));
                }
                values
                    .iter()
                    .flat_map(|&v| (v as u16).to_le_bytes())
                    .collect()
            }
        };
        *slot = (bytes, is_bytes(c));
    }
    ColorPalette::from_bulk(&descriptors, data, segmented_data)
        .map(|p| PaletteSource::Inline(Arc::new(p)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn d(entries: usize, first_mapped: i32, bits: u8) -> Descriptor {
        Descriptor {
            entries,
            first_mapped,
            bits,
        }
    }

    fn le(words: &[u16]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn grey(entries: usize, first: i32, bits: u8, words: &[u16]) -> ColorPalette {
        let ds = [d(entries, first, bits); 3];
        ColorPalette::from_bulk(
            &ds,
            [(le(words), false), (le(words), false), (le(words), false)],
            false,
        )
        .unwrap()
    }

    #[test]
    fn palette_8_bit_one_entry_per_word() {
        let p = grey(4, 0, 8, &[0, 10, 20, 255]);
        assert_eq!(p.rgb, vec![0, 0, 0, 10, 10, 10, 20, 20, 20, 255, 255, 255]);
    }

    #[test]
    fn palette_8_bit_packed() {
        // Two entries per word, the first in the low byte.
        let p = grey(4, 0, 8, &[40 << 8 | 7, 255 << 8 | 20]);
        assert_eq!(p.entry(0), [7; 3]);
        assert_eq!(p.entry(1), [40; 3]);
        assert_eq!(p.entry(3), [255; 3]);
        // OB data: one byte per entry.
        let ds = [d(3, 0, 8); 3];
        let p = ColorPalette::from_bulk(
            &ds,
            [
                (vec![1, 2, 3], true),
                (vec![4, 5, 6], true),
                (vec![7, 8, 9], true),
            ],
            false,
        )
        .unwrap();
        assert_eq!(p.entry(1), [2, 5, 8]);
    }

    #[test]
    fn palette_16_bit() {
        let p = grey(3, 0, 16, &[0, 0x8080, 0xFFFF]);
        assert_eq!(p.rgb, vec![0, 0, 0, 128, 128, 128, 255, 255, 255]);
        // (v + 128) / 257: 128 → 0, 129 → 1.
        assert_eq!(to_8_bits(128, 16), 0);
        assert_eq!(to_8_bits(129, 16), 1);
    }

    #[test]
    fn segmented_discrete_linear_indirect() {
        // Discrete [0, 100], linear to 200 over 2 (150, 200), then an
        // indirect copy of the first two segments from word 0: 0, 100, 150, 200.
        let words = [0, 2, 0, 100, 1, 2, 200, 2, 2, 0, 0];
        assert_eq!(
            segmented(&words, 8).unwrap(),
            vec![0, 100, 150, 200, 0, 100, 150, 200]
        );
        // Linear segments round half to even (numpy): 0 → 3 over 2 = 1.5, 3.
        assert_eq!(segmented(&[0, 1, 0, 1, 2, 3], 3).unwrap(), vec![0, 2, 3]);
        assert_eq!(segmented(&[0, 1, 1, 1, 2, 4], 3).unwrap(), vec![1, 2, 4]);
    }

    #[test]
    fn indirect_segment_loop_is_refused() {
        // A discrete value, then an indirect segment copying itself (offset 3).
        let words = [0, 1, 5, 2, 1, 3, 0];
        assert!(segmented(&words, 1000).is_err());
        // Copying itself and the discrete segment: bounded too.
        let words = [0, 1, 5, 2, 2, 0, 0];
        assert!(segmented(&words, 65_536).is_err());
    }

    #[test]
    fn indirect_offset_out_of_range_is_refused() {
        assert!(segmented(&[0, 1, 5, 2, 1, 50, 0], 4).is_err());
        assert!(segmented(&[0, 1, 5, 2, 1, 0, 1], 4).is_err());
        assert!(segmented(&[2, 1, 0, 0], 4).is_err());
        assert!(segmented(&[1, 4, 9], 4).is_err());
        assert!(segmented(&[0, 9, 1, 2], 4).is_err());
        assert!(segmented(&[7, 1, 0], 1).is_err());
    }

    #[test]
    fn first_mapped_value_shifts_indices() {
        let p = grey(3, 100, 8, &[10, 20, 30]);
        assert_eq!(p.entry(99), [10; 3]);
        assert_eq!(p.entry(100), [10; 3]);
        assert_eq!(p.entry(101), [20; 3]);
        assert_eq!(p.entry(102), [30; 3]);
        assert_eq!(p.entry(5000), [30; 3]);
        let frame = ImageFrame {
            width: 3,
            height: 1,
            data: PixelData::U16(vec![0, 101, 65535]),
        };
        assert_eq!(
            p.apply(&frame).unwrap().data,
            PixelData::Rgb8(vec![10, 10, 10, 20, 20, 20, 30, 30, 30])
        );
    }

    #[test]
    fn first_mapped_value_is_signed_for_signed_pixels() {
        assert_eq!(
            Descriptor::new(&[256, 65_408, 8], true)
                .unwrap()
                .first_mapped,
            -128
        );
        assert_eq!(
            Descriptor::new(&[256, 65_408, 8], false)
                .unwrap()
                .first_mapped,
            65_408
        );
        assert_eq!(
            Descriptor::new(&[256, -128, 8], false)
                .unwrap()
                .first_mapped,
            -128
        );
        let p = grey(2, -1, 8, &[1, 2]);
        let frame = ImageFrame {
            width: 2,
            height: 1,
            data: PixelData::I16(vec![-1, 0]),
        };
        assert_eq!(
            p.apply(&frame).unwrap().data,
            PixelData::Rgb8(vec![1, 1, 1, 2, 2, 2])
        );
    }

    #[test]
    fn descriptor_of_0_entries_means_65536() {
        assert_eq!(Descriptor::new(&[0, 0, 16], false).unwrap().entries, 65_536);
        assert!(Descriptor::new(&[4, 0, 12], false).is_err());
        assert!(Descriptor::new(&[4, 0], false).is_err());
        assert!(Descriptor::new(&[70_000, 0, 8], false).is_err());
    }

    #[test]
    fn table_shorter_than_descriptor_is_refused() {
        let ds = [d(4, 0, 16); 3];
        let short = (le(&[1, 2, 3]), false);
        assert!(
            ColorPalette::from_bulk(&ds, [short.clone(), short.clone(), short], false).is_err()
        );
    }

    #[test]
    fn channels_of_different_lengths_are_refused() {
        let ds = [d(2, 0, 8), d(3, 0, 8), d(2, 0, 8)];
        let data = (le(&[1, 2, 3]), false);
        assert!(ColorPalette::from_bulk(&ds, [data.clone(), data.clone(), data], false).is_err());
    }

    fn palette_json(data: serde_json::Value) -> DicomJson {
        let mut v = json!({});
        for (c, (desc, tag, _)) in CHANNELS.iter().enumerate() {
            v[crate::json::tag_key(*desc)] = json!({"vr": "US", "Value": [2, 0, 8]});
            v[crate::json::tag_key(*tag)] = data[c].clone();
        }
        DicomJson::from_value(v).unwrap()
    }

    #[test]
    fn metadata_give_an_inline_or_a_bulk_palette() {
        use base64::Engine;
        let b64 = |w: &[u16]| base64::engine::general_purpose::STANDARD.encode(le(w));
        let inline = palette_json(json!([
            {"vr": "OW", "InlineBinary": b64(&[1, 2])},
            {"vr": "OW", "InlineBinary": b64(&[3, 4])},
            {"vr": "OW", "InlineBinary": b64(&[5, 6])},
        ]));
        let PaletteSource::Inline(p) = palette_source(&inline, false) else {
            panic!("inline palette expected");
        };
        assert_eq!(p.rgb, vec![1, 3, 5, 2, 4, 6]);
        let bulk = palette_json(json!([
            {"vr": "OW", "BulkDataURI": "http://pacs/r"},
            {"vr": "OW", "BulkDataURI": "http://pacs/g"},
            {"vr": "OW", "BulkDataURI": "http://pacs/b"},
        ]));
        let PaletteSource::Bulk(b) = palette_source(&bulk, false) else {
            panic!("bulk palette expected");
        };
        assert_eq!(b.uris[1], ("http://pacs/g".to_owned(), false));
        assert!(!b.segmented);
        let p = b.palette([le(&[1, 2]), le(&[3, 4]), le(&[5, 6])]).unwrap();
        assert_eq!(p.entry(1), [2, 4, 6]);
        let broken = palette_json(json!([{"vr": "OW"}, {"vr": "OW"}, {"vr": "OW"}]));
        assert!(matches!(
            palette_source(&broken, false),
            PaletteSource::Invalid(_)
        ));
    }

    macro_rules! fixture {
        ($name:literal, $ext:literal) => {
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/codec/",
                $name,
                $ext
            ))
            .as_slice()
        };
    }

    #[test]
    fn palette_matches_pydicom_on_the_chart() {
        // Each palette fixture: its metadata as DICOM JSON (InlineBinary),
        // its indices, and pydicom's rendering.
        for (json, indices, rendered, sixteen) in [
            (
                fixture!("color-palette-8", ".json"),
                fixture!("color-palette-8", ".bin"),
                fixture!("color-palette-8", ".rgb"),
                false,
            ),
            (
                fixture!("color-palette-16", ".json"),
                fixture!("color-palette-16", ".bin"),
                fixture!("color-palette-16", ".rgb"),
                true,
            ),
            (
                fixture!("color-palette-shifted", ".json"),
                fixture!("color-palette-shifted", ".bin"),
                fixture!("color-palette-shifted", ".rgb"),
                true,
            ),
        ] {
            let ds = DicomJson::parse(std::str::from_utf8(json).unwrap()).unwrap();
            let PaletteSource::Inline(palette) = palette_source(&ds, false) else {
                panic!("inline palette expected");
            };
            let data = if sixteen {
                PixelData::U16(
                    indices
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&w| u16::from_le_bytes(w))
                        .collect(),
                )
            } else {
                PixelData::U8(indices.to_vec())
            };
            let frame = ImageFrame {
                width: 128,
                height: 128,
                data,
            };
            let PixelData::Rgb8(rgb) = palette.apply(&frame).unwrap().data else {
                panic!("RGB expected");
            };
            let worst = rgb
                .iter()
                .zip(rendered)
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap();
            assert!(worst <= 2, "worst {worst}");
        }
    }
}
