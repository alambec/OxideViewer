//! NAL units of a byte stream (H.264 Annex B, HEVC Annex B): each one
//! after a start code `00 00 01`, the `00` before it (a 4-byte start code,
//! `zero_byte`) counted in the unit's span, the trailing zero bytes of the
//! stream left out of its payload.

use std::ops::Range;

/// One NAL unit of a byte stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Nal {
    /// Where its start code begins (its `zero_byte` included): an access
    /// unit starting with this NAL unit starts here.
    pub start: usize,
    /// Its bytes, header included, without the start code nor the zero
    /// bytes that follow it.
    pub payload: Range<usize>,
}

/// The position of the next `00 00 01` at or after `from`.
pub(crate) fn find_start_code(data: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 3 <= data.len() {
        // Find the next 0x01, then look back at its two bytes.
        let one = data[i + 2..].iter().position(|&b| b == 1)? + i + 2;
        if data[one - 1] == 0 && data[one - 2] == 0 {
            return Some(one - 2);
        }
        i = one - 1;
    }
    None
}

/// The NAL units of `data`, in order. Bytes before the first start code
/// are skipped.
pub(crate) fn nal_units(data: &[u8]) -> NalUnits<'_> {
    NalUnits {
        data,
        next: find_start_code(data, 0),
    }
}

pub(crate) struct NalUnits<'a> {
    data: &'a [u8],
    /// Position of the next start code.
    next: Option<usize>,
}

impl Iterator for NalUnits<'_> {
    type Item = Nal;

    fn next(&mut self) -> Option<Nal> {
        let code = self.next?;
        let begin = code + 3;
        let following = find_start_code(self.data, begin);
        self.next = following;
        let mut end = following.unwrap_or(self.data.len());
        // trailing_zero_8bits, and the zero_byte of the next start code.
        while end > begin && self.data[end - 1] == 0 {
            end -= 1;
        }
        let start = if code > 0 && self.data[code - 1] == 0 {
            code - 1
        } else {
            code
        };
        Some(Nal {
            start,
            payload: begin..end,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_units_and_their_spans() {
        let data = [
            0, 0, 0, 1, 0x67, 1, 2, // 4-byte start code
            0, 0, 1, 0x68, 3, 0, // 3-byte start code, a trailing zero
            0, 0, 0, 1, 0x65, 0, 0, 2, 9, 0, 0, // 00 00 02 is no start code
        ];
        let nals: Vec<Nal> = nal_units(&data).collect();
        assert_eq!(
            nals,
            [
                Nal {
                    start: 0,
                    payload: 4..7
                },
                Nal {
                    start: 7,
                    payload: 10..12
                },
                Nal {
                    start: 13,
                    payload: 17..22
                },
            ]
        );
        assert_eq!(nal_units(&[1, 2, 3]).count(), 0);
        assert_eq!(nal_units(&[0, 0, 1]).collect::<Vec<_>>().len(), 1);
    }
}
