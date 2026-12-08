//! Memory of MPEG-2 decoding (BF-13 task 7): a seek far into a long GOP
//! outputs a picture per unit, which `Mpeg2Decoder::frame` must drop as they
//! come, keeping only the frame asked for and its reserve. Measured by the
//! peak resident size of this test binary (`VmHWM`, Linux), one test only so
//! that nothing runs beside it.

use oxideviewer_core::video::{MPEG2_RESERVE, Mpeg2Decoder, TimingHints, index_video};

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    n: usize,
}

impl Bits {
    fn put(&mut self, value: u32, bits: usize) {
        for i in (0..bits).rev() {
            if self.n.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> i) & 1 == 1
                && let Some(b) = self.bytes.last_mut()
            {
                *b |= 0x80 >> (self.n % 8);
            }
            self.n += 1;
        }
    }
}

/// Sequence header and extension, Main Profile at Main Level, 4:2:0.
fn sequence(w: u32, h: u32) -> Vec<u8> {
    let mut s = Bits::default();
    s.put(w, 12);
    s.put(h, 12);
    s.put(2, 4); // 4:3
    s.put(3, 4); // 25 fps
    s.put(1000, 18);
    s.put(1, 1);
    s.put(100, 10);
    s.put(0, 3);
    let mut e = Bits::default();
    e.put(1, 4);
    e.put(0x48, 8);
    e.put(1, 1); // progressive_sequence
    e.put(1, 2); // 4:2:0
    e.put(0, 4);
    e.put(0, 12);
    e.put(1, 1);
    e.put(0, 8 + 1 + 2 + 5);
    let mut out = vec![0, 0, 1, 0xB3];
    out.extend(s.bytes);
    out.extend([0, 0, 1, 0xB5]);
    out.extend(e.bytes);
    out
}

/// A frame picture of `coding_type` (1 I, 2 P) with one slice of junk: the
/// decoder conceals it and still outputs the picture.
fn picture(coding_type: u32, temporal_reference: u32) -> Vec<u8> {
    let mut h = Bits::default();
    h.put(temporal_reference, 10);
    h.put(coding_type, 3);
    h.put(0xFFFF, 16);
    if coding_type == 2 {
        h.put(0, 1);
        h.put(7, 3);
    }
    let mut e = Bits::default();
    e.put(8, 4);
    e.put(0xFFFF, 16);
    e.put(0, 2);
    e.put(3, 2); // frame picture
    e.put(0, 10);
    e.put(1, 1); // progressive_frame
    e.put(0, 1);
    let mut out = vec![0, 0, 1, 0x00];
    out.extend(h.bytes);
    out.extend([0, 0, 1, 0xB5]);
    out.extend(e.bytes);
    out.extend([0, 0, 1, 0x01, 0x80, 0x80]);
    out
}

/// Peak resident size so far, bytes.
fn peak_rss() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

#[test]
fn a_seek_into_a_long_gop_keeps_memory_bounded() {
    // One I picture, then 999 P pictures of 352 × 288 (152 064 bytes a
    // frame): kept all, the outputs of the seek would take 150 MB.
    let (w, h) = (352, 288);
    let mut es = sequence(w, h);
    es.extend(picture(1, 0));
    for k in 1..1000 {
        es.extend(picture(2, k % 1024));
    }
    let video = index_video(es, None, &TimingHints::default()).unwrap();
    assert_eq!(video.index.frames(), 1000);
    let mut decoder = Mpeg2Decoder::new(&video, Some(1000)).unwrap();
    let Some(before) = peak_rss() else {
        eprintln!("no /proc/self/status: skipped");
        return;
    };
    let frame = decoder.frame(&video, 999).unwrap();
    assert_eq!((frame.present, frame.width, frame.height), (999, w, h));
    assert!(decoder.concealed_slices() >= 1000);
    let after = peak_rss().unwrap();
    // The decoder's own pictures (13, its budget), the reserve and the
    // frame: about 3.5 MB; 32 MiB leaves room for the allocator.
    let frame_bytes = u64::from(w * h) * 3 / 2;
    let bound = 32 << 20;
    assert!(
        after - before <= bound,
        "peak grew by {} bytes (frame {frame_bytes} bytes, reserve {MPEG2_RESERVE})",
        after - before
    );
}
