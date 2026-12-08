//! ITU-T G.711 expansion of 8-bit μ-law and A-law codes to 16-bit linear
//! values: the decoder output values of G.711 tables 1 and 2 (13- and 14-bit
//! uniform codes) scaled to 16 bits as Sun's `g711.c` (and CPython's
//! `audioop`) do, μ-law spanning ±32124, A-law ±32256.
//!
//! DICOM stores the codes « without the alternate bit inversion used for PCM
//! transmission through the telephone network » (PS3.3 C.10.9.1.5, note of
//! table C.10-10). That inversion only exists for the A-law: G.711 table 1
//! gives its « character signal before inversion of the even bits » (column
//! 6, `128 + n` for positive values) and note 2 inverts bits 2, 4, 6 and 8
//! for transmission. A DICOM A-law byte is that column 6 signal, so it is
//! read as is, where Sun's `alaw2linear` (telephone bytes) first undoes the
//! inversion (`^ 0x55`): a telephone byte is the DICOM code `^ 0x55`. The
//! μ-law has no alternate inversion: table 2's character signal (`255 − n`,
//! every magnitude bit inverted) is the code itself, the same in DICOM, Sun
//! and `audioop`.

/// The linear value of a μ-law code.
pub const fn mu_law(code: u8) -> i16 {
    let u = !code;
    let exponent = (u >> 4) & 7;
    let mantissa = (u & 0x0f) as i32;
    let magnitude = (((mantissa << 3) + 0x84) << exponent) - 0x84;
    if u & 0x80 != 0 {
        -magnitude as i16
    } else {
        magnitude as i16
    }
}

/// The linear value of a DICOM A-law code (G.711 table 1, column 6: no
/// even-bit inversion to undo).
pub const fn a_law(code: u8) -> i16 {
    let a = code;
    let exponent = ((a >> 4) & 7) as i32;
    let mantissa = (a & 0x0f) as i32;
    let magnitude = if exponent == 0 {
        (mantissa << 4) + 8
    } else {
        ((mantissa << 4) + 0x108) << (exponent - 1)
    };
    if a & 0x80 != 0 {
        magnitude as i16
    } else {
        -magnitude as i16
    }
}

const fn mu_table() -> [i16; 256] {
    let mut out = [0i16; 256];
    let mut i = 0;
    while i < 256 {
        out[i] = mu_law(i as u8);
        i += 1;
    }
    out
}

const fn a_table() -> [i16; 256] {
    let mut out = [0i16; 256];
    let mut i = 0;
    while i < 256 {
        out[i] = a_law(i as u8);
        i += 1;
    }
    out
}

/// The 256 μ-law codes expanded.
pub static MU_LAW: [i16; 256] = mu_table();
/// The 256 A-law codes expanded.
pub static A_LAW: [i16; 256] = a_table();

/// The μ-law code of a 16-bit linear value (Sun's `linear2ulaw`: 14-bit
/// magnitude, bias 0x84, clipped at 8159), as an encoder writes it. Every
/// code expands back to itself through [`mu_law`] (up to the two zeros).
pub const fn encode_mu_law(linear: i16) -> u8 {
    const BIAS: i32 = 0x84;
    const CLIP: i32 = 8159;
    let mut value = (linear as i32) >> 2;
    let mask: u8 = if value < 0 {
        value = -value;
        0x7f
    } else {
        0xff
    };
    if value > CLIP {
        value = CLIP;
    }
    value += BIAS >> 2;
    let segment = segment_of(value, 0x3f);
    if segment >= 8 {
        return 0x7f ^ mask;
    }
    let code = ((segment << 4) as i32 | ((value >> (segment + 1)) & 0x0f)) as u8;
    code ^ mask
}

/// The DICOM A-law code of a 16-bit linear value (Sun's `linear2alaw`,
/// 13-bit magnitude, without its even-bit inversion: G.711 table 1, column
/// 6). Every code expands back to itself through [`a_law`].
pub const fn encode_a_law(linear: i16) -> u8 {
    let mut value = (linear as i32) >> 3;
    let mask: u8 = if value >= 0 {
        0x80
    } else {
        value = -value - 1;
        0x00
    };
    let segment = segment_of(value, 0x1f);
    if segment >= 8 {
        return 0x7f ^ mask;
    }
    let mut code = (segment << 4) as i32;
    code |= if segment < 2 {
        (value >> 1) & 0x0f
    } else {
        (value >> segment) & 0x0f
    };
    (code as u8) ^ mask
}

/// The first of the 8 segments whose end (`first_end`, doubled each
/// segment plus one) holds `value`; 8 beyond.
const fn segment_of(value: i32, first_end: i32) -> u32 {
    let mut end = first_end;
    let mut segment = 0;
    while segment < 8 {
        if value <= end {
            return segment;
        }
        end = end * 2 + 1;
        segment += 1;
    }
    8
}
