//! Palette Color Lookup Table of a Pseudo-Color Softcopy Presentation State.

use dicom_object::InMemDicomObject;

use super::{Notice, Palette};
#[cfg(test)]
use crate::image::palette::CHANNELS;
use crate::image::palette::dataset_channels;

impl Palette {
    /// Reads the palette of a dataset: `Ok(None)` when it has none, `Err` when it cannot be used.
    /// The table is read as an image's (`image::palette`: plain or segmented with discrete,
    /// linear and indirect segments); its First Mapped Value is ignored here (0-based indices).
    pub fn from_dataset(obj: &InMemDicomObject) -> Result<Option<Palette>, Notice> {
        let malformed = |_| Notice::Malformed("PaletteColorLookupTable".into());
        let Some([(dr, red), (dg, green), (db, blue)]) =
            dataset_channels(obj, false).map_err(malformed)?
        else {
            return Ok(None);
        };
        if red.len() != green.len() || red.len() != blue.len() {
            return Err(Notice::Malformed("PaletteColorLookupTable".into()));
        }
        let bits = if [dr.bits, dg.bits, db.bits].contains(&16) {
            16
        } else {
            8
        };
        Ok(Some(Palette {
            red,
            green,
            blue,
            bits,
        }))
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.red.len()
    }

    pub fn is_empty(&self) -> bool {
        self.red.is_empty()
    }

    /// RGBA bytes, resampled (nearest entry) to at most `max_entries` entries.
    pub fn to_rgba(&self, max_entries: usize) -> Vec<u8> {
        let n = self.len();
        let m = n.min(max_entries.max(1));
        let byte = |v: u16| {
            if self.bits == 16 {
                (v >> 8) as u8
            } else {
                v as u8
            }
        };
        let mut out = Vec::with_capacity(m * 4);
        for k in 0..m {
            let i = if m == 1 {
                0
            } else {
                (k * (n - 1) + (m - 1) / 2) / (m - 1)
            };
            out.extend_from_slice(&[
                byte(self.red[i]),
                byte(self.green[i]),
                byte(self.blue[i]),
                255,
            ]);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dicom_core::value::PrimitiveValue;
    use dicom_core::{DataElement, Tag, VR};

    fn us(tag: Tag, v: &[u16]) -> DataElement<InMemDicomObject> {
        DataElement::new(
            tag,
            VR::US,
            PrimitiveValue::U16(v.iter().copied().collect()),
        )
    }
    fn ow(tag: Tag, v: &[u16]) -> DataElement<InMemDicomObject> {
        DataElement::new(
            tag,
            VR::OW,
            PrimitiveValue::U16(v.iter().copied().collect()),
        )
    }

    fn dataset(
        entries: u16,
        bits: u16,
        data: impl Fn(usize) -> Vec<u16>,
        seg: bool,
    ) -> InMemDicomObject {
        let mut elements = Vec::new();
        for (c, (d, t, s)) in CHANNELS.iter().enumerate() {
            elements.push(us(*d, &[entries, 0, bits]));
            elements.push(ow(if seg { *s } else { *t }, &data(c)));
        }
        InMemDicomObject::from_element_iter(elements)
    }

    #[test]
    fn plain_palette_is_read_in_8_and_16_bits() {
        // 8 bits, one entry per word (the seed's layout).
        let one_per_word = dataset(4, 8, |c| vec![c as u16, 10, 20, 255], false);
        let p = Palette::from_dataset(&one_per_word).unwrap().unwrap();
        assert_eq!((p.len(), p.bits), (4, 8));
        assert_eq!(p.to_rgba(4096)[4..8], [10, 10, 10, 255]);
        // 8 bits, two entries per word, first in the low byte.
        let packed = dataset(
            4,
            8,
            |c| vec![(40 + c as u16) << 8 | 7, 255 << 8 | 20],
            false,
        );
        let p = Palette::from_dataset(&packed).unwrap().unwrap();
        assert_eq!(p.red, vec![7, 40, 20, 255]);
        // 16 bits.
        let wide = dataset(2, 16, |c| vec![0x0100 * (c as u16 + 1), 0xFFFF], false);
        let p = Palette::from_dataset(&wide).unwrap().unwrap();
        assert_eq!(p.to_rgba(4096), [1, 2, 3, 255, 255, 255, 255, 255]);
        assert!(
            Palette::from_dataset(&InMemDicomObject::new_empty())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn segmented_linear_palette_is_expanded() {
        // Discrete [0, 100], then linear to 200 over 2 entries, so 0, 100, 150, 200.
        let obj = dataset(4, 16, |_| vec![0, 2, 0, 100, 1, 2, 200], true);
        let p = Palette::from_dataset(&obj).unwrap().unwrap();
        assert_eq!(p.red, vec![0, 100, 150, 200]);
    }

    #[test]
    fn indirect_segment_is_expanded() {
        // Discrete [5, 6], then an indirect copy of it (word offset 0).
        let obj = dataset(4, 16, |_| vec![0, 2, 5, 6, 2, 1, 0, 0], true);
        let p = Palette::from_dataset(&obj).unwrap().unwrap();
        assert_eq!(p.red, vec![5, 6, 5, 6]);
        // A table the data cannot fill is malformed.
        let obj = dataset(4, 16, |_| vec![0, 1, 5, 2, 1, 0, 0], true);
        assert!(matches!(
            Palette::from_dataset(&obj),
            Err(Notice::Malformed(_))
        ));
    }

    #[test]
    fn rgba_is_resampled_to_the_limit() {
        let p = Palette {
            red: (0..8).collect(),
            green: vec![0; 8],
            blue: vec![0; 8],
            bits: 8,
        };
        let rgba = p.to_rgba(4);
        assert_eq!(rgba.len(), 16);
        assert_eq!((rgba[0], rgba[12]), (0, 7));
    }
}
