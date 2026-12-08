// SPDX-License-Identifier: MIT OR Apache-2.0
// OxideViewer's test of its change to the vendored decoder (README.md): the
// intra DC predictor of an MPEG-1 slice is bounded.

use oxideviewer_mpeg2::Decoder;

/// A minimal bit writer.
struct W {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl W {
    fn new() -> W {
        W {
            out: Vec::new(),
            acc: 0,
            n: 0,
        }
    }

    fn put(&mut self, v: u32, bits: u32) {
        for i in (0..bits).rev() {
            self.acc = (self.acc << 1) | u64::from((v >> i) & 1);
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.acc as u8);
                self.acc = 0;
                self.n = 0;
            }
        }
    }

    fn code(&mut self, s: &str) {
        for c in s.chars().filter(|c| *c != ' ') {
            self.put(u32::from(c == '1'), 1);
        }
    }

    fn start(&mut self, code: u8) {
        while self.n != 0 {
            self.put(0, 1);
        }
        self.out.extend_from_slice(&[0, 0, 1, code]);
    }
}

/// An MPEG-1 (no sequence extension) 4080 x 2064 I picture, one slice of
/// 32 895 intra macroblocks whose luma DC differentials are all +2047: the
/// predictor would pass 2^28 and `dc_pred * 8` overflow `i32` (BF-13 audit,
/// F4).
fn mpeg1_dc_run() -> Vec<u8> {
    let (width, height) = (4080u32, 2064u32);
    let mut w = W::new();
    w.start(0xB3);
    w.put(width, 12);
    w.put(height, 12);
    w.put(1, 4); // pel_aspect_ratio
    w.put(3, 4); // 25 fps
    w.put(1000, 18);
    w.put(1, 1);
    w.put(10, 10);
    w.put(0, 3); // constrained_parameters_flag, no matrices
    w.start(0x00);
    w.put(0, 10); // temporal_reference
    w.put(1, 3); // I
    w.put(0xFFFF, 16);
    w.put(0, 1); // extra_bit_picture
    w.start(0x01);
    w.put(8, 5); // quantizer_scale
    w.put(0, 1); // extra_bit_slice
    let macroblocks = (width / 16) * (height / 16);
    for _ in 0..macroblocks {
        w.code("1"); // address increment 1
        w.code("1"); // intra
        for _ in 0..4 {
            w.code("1111 1111 1"); // dct_dc_size_luminance 11
            w.put(0x7FF, 11);
            w.code("10"); // end of block
        }
        for _ in 0..2 {
            w.code("00"); // dct_dc_size_chrominance 0
            w.code("10");
        }
    }
    w.start(0xB7);
    w.out
}

#[test]
fn mpeg1_dc_predictor_run_is_a_slice_error_not_an_overflow() {
    let stream = mpeg1_dc_run();
    let mut decoder = Decoder::new();
    let mut pictures = decoder.decode(&stream, 0).unwrap_or_default();
    pictures.extend(decoder.flush());
    assert_eq!(pictures.len(), 1, "the picture still comes out, concealed");
    assert!(decoder.errors() >= 1);
    assert_eq!(decoder.last_error(), Some("DC predictor out of range"));
}
