//! Bit reading of the headers of a video stream: fixed-length fields,
//! Exp-Golomb codes (H.264 and HEVC 9.2), and the removal of emulation
//! prevention bytes (H.264 7.4.1, HEVC 7.4.2). Every read returns `None`
//! past the end: a forged header never panics.

/// Reads bits most significant first.
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    /// Position in bits.
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        BitReader { data, pos: 0 }
    }

    pub(crate) fn bits_left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.pos)
    }

    /// `n` bits (at most 32) as an unsigned number.
    pub(crate) fn u(&mut self, n: u32) -> Option<u32> {
        if n > 32 || (n as usize) > self.bits_left() {
            return None;
        }
        let mut v: u64 = 0;
        for _ in 0..n {
            let byte = self.data[self.pos / 8];
            let bit = (byte >> (7 - (self.pos % 8))) & 1;
            v = (v << 1) | u64::from(bit);
            self.pos += 1;
        }
        Some(v as u32)
    }

    pub(crate) fn flag(&mut self) -> Option<bool> {
        self.u(1).map(|b| b == 1)
    }

    pub(crate) fn skip(&mut self, n: usize) -> Option<()> {
        if n > self.bits_left() {
            return None;
        }
        self.pos += n;
        Some(())
    }

    /// An unsigned Exp-Golomb code, `ue(v)`; `None` beyond 31 leading
    /// zeros (no syntax element of the headers read here needs more).
    pub(crate) fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let rest = self.u(zeros)?;
        let value = (1u64 << zeros) - 1 + u64::from(rest);
        u32::try_from(value).ok()
    }

    /// A signed Exp-Golomb code, `se(v)`.
    pub(crate) fn se(&mut self) -> Option<i32> {
        let k = i64::from(self.ue()?);
        let v = if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) };
        i32::try_from(v).ok()
    }
}

/// The RBSP of the NAL unit payload `nal` (header included or not): its
/// bytes without the emulation prevention bytes (`0x03` after two zero
/// bytes), at most `max` of them — the headers read here sit in the first
/// bytes of their NAL unit.
pub(crate) fn unescape(nal: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len().min(max));
    let mut zeros = 0;
    for &b in nal {
        if out.len() >= max {
            break;
        }
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb_codes() {
        // 1 | 010 | 011 | 00100 | 00101 → ue 0, 1, 2, 3, 4.
        let data = [0b1010_0110, 0b0100_0010, 0b1000_0000];
        let mut r = BitReader::new(&data);
        let v: Vec<u32> = (0..5).map(|_| r.ue().unwrap()).collect();
        assert_eq!(v, [0, 1, 2, 3, 4]);
        // se: 1 → 0, 010 → 1, 011 → -1, 00100 → 2, 00101 → -2.
        let mut r = BitReader::new(&data);
        let v: Vec<i32> = (0..5).map(|_| r.se().unwrap()).collect();
        assert_eq!(v, [0, 1, -1, 2, -2]);
        assert_eq!(BitReader::new(&[0, 0, 0, 0, 0]).ue(), None);
        assert_eq!(BitReader::new(&[]).u(1), None);
        let mut r = BitReader::new(&[0xAB, 0xCD]);
        assert_eq!(r.u(4), Some(0xA));
        assert_eq!(r.u(12), Some(0xBCD));
        assert_eq!(r.u(1), None);
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        assert_eq!(
            unescape(&[0x67, 0, 0, 3, 1, 0, 0, 3, 0, 3], 64),
            [0x67, 0, 0, 1, 0, 0, 0, 3]
        );
        assert_eq!(unescape(&[1, 2, 3, 4], 2), [1, 2]);
    }
}
