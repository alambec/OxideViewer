//! The MPEG-2 decoder on the fixture against ffmpeg's decoding
//! (`EXPECTED.json`), random seeks, the audit's guards and mutations.

use super::*;
use crate::video::{MAX_MPEG2_SIZE, TimingHints, VideoColor, VideoIndex, index_video};
use serde_json::Value;

const FIXTURE: &[u8] = include_bytes!("../../../tests/fixtures/video/mpeg2-mpml.m2v");

fn video_of(bytes: &[u8]) -> Video {
    index_video(bytes.to_vec(), None, &TimingHints::default()).unwrap()
}

fn expected() -> Value {
    let all: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/video/EXPECTED.json")).unwrap();
    all["streams"]["mpeg2-mpml.m2v"].clone()
}

/// The barcode of `scripts/highdicom/make_video_fixtures.py`: 8 blocks of
/// 16 × 24 at x = 32 + 16 k, y = 8, the mean luma of 8 × 8 at each centre
/// against 125.5.
fn barcode(f: &Mpeg2Frame) -> u32 {
    let w = f.width as usize;
    let mut n = 0;
    for k in 0..8 {
        let x0 = 32 + 16 * k + 4;
        let mut sum = 0u32;
        for y in 16..24 {
            for x in x0..x0 + 8 {
                sum += u32::from(f.y[y * w + x]);
            }
        }
        n = (n << 1) | u32::from(f64::from(sum) / 64.0 >= 125.5);
    }
    n
}

/// Patch means over the inner 24 × 24 of the four 32 × 32 patches at y =
/// 100: (Y, Cb, Cr) and the RGB of [`Mpeg2Frame::to_rgba`].
fn patches(f: &Mpeg2Frame, rgba: &[u8]) -> Vec<([f64; 3], [f64; 3])> {
    let (w, cw) = (f.width as usize, f.chroma_width());
    [8usize, 56, 104, 152]
        .iter()
        .map(|&x0| {
            let (y0, m, size) = (100usize, 4usize, 32usize);
            let mut ycc = [0.0; 3];
            let mut rgb = [0.0; 3];
            let n = ((size - 2 * m) * (size - 2 * m)) as f64;
            for y in y0 + m..y0 + size - m {
                for x in x0 + m..x0 + size - m {
                    ycc[0] += f64::from(f.y[y * w + x]) / n;
                    for c in 0..3 {
                        rgb[c] += f64::from(rgba[(y * w + x) * 4 + c]) / n;
                    }
                }
            }
            let nc = n / 4.0;
            for y in (y0 + m) / 2..(y0 + size - m) / 2 {
                for x in (x0 + m) / 2..(x0 + size - m) / 2 {
                    ycc[1] += f64::from(f.cb[y * cw + x]) / nc;
                    ycc[2] += f64::from(f.cr[y * cw + x]) / nc;
                }
            }
            (ycc, rgb)
        })
        .collect()
}

fn sequential(video: &Video) -> Vec<Mpeg2Frame> {
    let mut d = Mpeg2Decoder::new(video, None).unwrap();
    (0..video.index.frames() as u32)
        .map(|p| d.frame(video, p).unwrap())
        .collect()
}

#[test]
fn fixture_decodes_as_ffmpeg_does() {
    let video = video_of(FIXTURE);
    let exp = expected();
    let frames = exp["frames"].as_array().unwrap();
    assert_eq!(video.index.frames(), 48);
    assert_eq!(frames.len(), 48);
    let color = video.index.color_space();
    assert_eq!(color.matrix, "smpte170m");
    let mut d = Mpeg2Decoder::new(&video, Some(48)).unwrap();
    assert_eq!(d.size(), (192, 144));
    let mut worst = 0.0f64;
    for p in 0..48u32 {
        let f = d.frame(&video, p).unwrap();
        assert_eq!((f.present, f.width, f.height), (p, 192, 144));
        assert_eq!(barcode(&f), p, "barcode of frame {p}");
        let e = &frames[p as usize];
        assert_eq!(e["barcode"].as_u64(), Some(u64::from(p)));
        let rgba = f.to_rgba(&color);
        assert_eq!(rgba.len(), 192 * 144 * 4);
        for (k, (ycc, rgb)) in patches(&f, &rgba).into_iter().enumerate() {
            for c in 0..3 {
                let ey = e["ycbcr"][k][c].as_f64().unwrap();
                let er = e["rgb"][k][c].as_f64().unwrap();
                worst = worst.max((ycc[c] - ey).abs()).max((rgb[c] - er).abs());
                assert!((ycc[c] - ey).abs() <= 2.0, "frame {p} patch {k} YCbCr {c}");
                assert!((rgb[c] - er).abs() <= 2.0, "frame {p} patch {k} RGB {c}");
            }
        }
    }
    assert_eq!((d.concealed_slices(), d.skipped_units()), (0, 0));
    // Played through, the decoder started once.
    assert_eq!(d.restarts(), 1);
    assert!(worst <= 1.0, "largest difference {worst}");
}

#[test]
fn random_seeks_give_the_same_frames() {
    let video = video_of(FIXTURE);
    let reference = sequential(&video);
    let mut d = Mpeg2Decoder::new(&video, None).unwrap();
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    for step in 0..300 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        // Random frames, and runs of next / previous frames.
        let target = match step % 3 {
            0 => (x % 48) as u32,
            1 => (d.state().output.unwrap_or(0) + 1).min(47),
            _ => d.state().output.unwrap_or(1).saturating_sub(1),
        };
        let f = d.frame(&video, target).unwrap();
        let r = &reference[target as usize];
        assert_eq!(f.present, target);
        assert!(
            f.y == r.y && f.cb == r.cb && f.cr == r.cr,
            "frame {target} at step {step}"
        );
    }
}

#[test]
fn frames_out_of_the_video_are_refused() {
    let video = video_of(FIXTURE);
    let mut d = Mpeg2Decoder::new(&video, None).unwrap();
    assert_eq!(d.frame(&video, 48), Err(Mpeg2Error::OutOfRange(48)));
    assert!(d.frame(&video, 47).is_ok());
}

/// The bytes of the fixture's first sequence extension (after `00 00 01
/// B5`).
fn sequence_extension_at(data: &[u8]) -> usize {
    data.windows(5)
        .position(|w| w[..4] == [0, 0, 1, 0xB5] && w[4] >> 4 == 1)
        .unwrap()
        + 4
}

/// A sequence extension: profile and level, chroma format, size
/// extensions (H.262 6.2.2.3), progressive, no bit rate extension.
fn sequence_extension(pl: u8, chroma: u8, size_ext: u8) -> [u8; 6] {
    let mut bits: u64 = 1; // extension_start_code_identifier
    let mut put = |v: u64, n: u32| bits = (bits << n) | (v & ((1 << n) - 1));
    put(u64::from(pl), 8);
    put(1, 1);
    put(u64::from(chroma), 2);
    put(u64::from(size_ext), 2);
    put(u64::from(size_ext), 2);
    put(0, 12);
    put(1, 1); // marker
    put(0, 8);
    put(0, 1);
    put(0, 2);
    put(0, 5);
    let b = bits.to_be_bytes();
    [b[2], b[3], b[4], b[5], b[6], b[7]]
}

fn with_sequence_extension(pl: u8, chroma: u8, size_ext: u8) -> Vec<u8> {
    let mut m = FIXTURE.to_vec();
    let at = sequence_extension_at(&m);
    m[at..at + 6].copy_from_slice(&sequence_extension(pl, chroma, size_ext));
    m
}

fn refused(bytes: &[u8], frames: Option<u32>) -> Mpeg2Error {
    let video = index_video(bytes.to_vec(), None, &TimingHints::default()).unwrap();
    Mpeg2Decoder::new(&video, frames).unwrap_err()
}

#[test]
fn guards_refuse_what_the_decoder_should_not_see() {
    // The fixture's own extension, rewritten as is, passes.
    let ok = with_sequence_extension(0x48, 1, 0);
    assert!(Mpeg2Decoder::new(&video_of(&ok), None).is_ok());
    // 4:2:2 profile, SNR profile, a reserved level, 4:2:2, size extension.
    let cases = [
        (0x85, 1, 0, Mpeg2Error::Profile(0x85)),
        (0x38, 1, 0, Mpeg2Error::Profile(0x38)),
        (0x47, 1, 0, Mpeg2Error::Profile(0x47)),
        (0x48, 2, 0, Mpeg2Error::Chroma(2)),
        (0x48, 1, 3, Mpeg2Error::SizeExtension),
    ];
    for (pl, chroma, ext, error) in cases {
        assert_eq!(
            refused(&with_sequence_extension(pl, chroma, ext), None),
            error
        );
    }
    // MPEG-1: the sequence extensions taken out.
    let mut mpeg1 = FIXTURE.to_vec();
    while let Some(at) = mpeg1
        .windows(5)
        .position(|w| w[..4] == [0, 0, 1, 0xB5] && w[4] >> 4 == 1)
    {
        mpeg1.drain(at..at + 10);
    }
    assert_eq!(refused(&mpeg1, None), Mpeg2Error::Mpeg1);
    // A sequence extension slipped after a slice (the audit's bypass of a
    // check of the extensions that follow a sequence header).
    let mut late = FIXTURE.to_vec();
    let slice = late
        .windows(4)
        .position(|w| w[..3] == [0, 0, 1] && w[3] == 0x01)
        .unwrap();
    let mut ext = vec![0, 0, 1, 0xB5];
    ext.extend_from_slice(&sequence_extension(0x48, 2, 3));
    late.splice(slice + 6..slice + 6, ext);
    assert!(matches!(
        refused(&late, None),
        Mpeg2Error::Chroma(2) | Mpeg2Error::SizeExtension
    ));
    // A second sequence header of another size; one beyond High Level.
    let mut other = FIXTURE.to_vec();
    let second = other
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == [0, 0, 1, 0xB3])
        .nth(1)
        .unwrap()
        .0;
    other[second + 4] = 0x0B; // horizontal_size 0x0B0 = 176
    assert_eq!(
        refused(&other, None),
        Mpeg2Error::SizeChange {
            first: (192, 144),
            then: (176, 144)
        }
    );
    let mut huge = FIXTURE.to_vec();
    for at in huge
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == [0, 0, 1, 0xB3])
        .map(|(at, _)| at)
        .collect::<Vec<_>>()
    {
        huge[at + 4..at + 7].copy_from_slice(&[0xFF, 0xFF, 0xFF]); // 4095 × 4095
    }
    assert_eq!(
        refused(&huge, None),
        Mpeg2Error::TooLarge {
            width: 4095,
            height: 4095
        }
    );
    // More units than twice Number of Frames (and 16).
    assert_eq!(
        refused(FIXTURE, Some(15)),
        Mpeg2Error::TooManyUnits {
            units: 48,
            declared: 15
        }
    );
    assert!(Mpeg2Decoder::new(&video_of(FIXTURE), Some(16)).is_ok());
    // Not MPEG-2.
    let h264 = include_bytes!("../../../tests/fixtures/video/h264-baseline.h264");
    assert!(matches!(refused(h264, None), Mpeg2Error::NotMpeg2(_)));
}

#[test]
fn a_unit_without_slices_is_skipped() {
    // Cut the slices out of the unit shown as frame 1 (a B picture).
    let video = video_of(FIXTURE);
    let index: &VideoIndex = &video.index;
    let unit = index.frame(1).unwrap().clone();
    assert_eq!(unit.kind, PictureKind::B);
    let chunk = video.chunk(unit.decode as usize);
    let first_slice = chunk
        .windows(4)
        .position(|w| w[..3] == [0, 0, 1] && (0x01..=0xAF).contains(&w[3]))
        .unwrap();
    let mut cut = FIXTURE[..unit.range.start + first_slice].to_vec();
    cut.extend_from_slice(&FIXTURE[unit.range.end..]);
    let video = video_of(&cut);
    assert_eq!(video.index.frames(), 48);
    let mut d = Mpeg2Decoder::new(&video, None).unwrap();
    assert_eq!(barcode(&d.frame(&video, 0).unwrap()), 0);
    assert_eq!(d.frame(&video, 1), Err(Mpeg2Error::NotDecoded(1)));
    assert_eq!(d.skipped_units(), 1);
    for p in 2..48 {
        assert_eq!(barcode(&d.frame(&video, p).unwrap()), p);
    }
}

#[test]
fn rgba_follows_the_matrix_and_range() {
    let frame = Mpeg2Frame {
        present: 0,
        width: 2,
        height: 2,
        y: vec![235, 16, 126, 126],
        cb: vec![128],
        cr: vec![128],
        kind: PictureKind::I,
        progressive: true,
    };
    let limited = VideoColor::default().color_space(144);
    let rgba = frame.to_rgba(&limited);
    assert_eq!(&rgba[..8], &[255, 255, 255, 255, 0, 0, 0, 255]);
    // Red in BT.601 and BT.709 limited range (H.273 equations).
    let red601 = Mpeg2Frame {
        y: vec![81; 4],
        cb: vec![90],
        cr: vec![240],
        ..frame.clone()
    };
    let px = &red601.to_rgba(&limited)[..3];
    assert!(px[0] >= 253 && px[1] <= 2 && px[2] <= 2, "{px:?}");
    let hd = VideoColor::default().color_space(1080);
    let red709 = Mpeg2Frame {
        y: vec![63; 4],
        cb: vec![102],
        cr: vec![240],
        ..frame.clone()
    };
    let px = &red709.to_rgba(&hd)[..3];
    assert!(px[0] >= 253 && px[1] <= 2 && px[2] <= 2, "{px:?}");
    // GBR (matrix 0).
    let gbr = VideoColor {
        matrix: Some(0),
        ..VideoColor::default()
    }
    .color_space(144);
    let px = &red601.to_rgba(&gbr)[..3];
    assert_eq!(px, &[240, 81, 90]);
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// The audit's mutators (one per run): random bytes, bit flips, header
/// bytes of a unit, a deletion or insertion, start codes, a copy.
fn mutate(rng: &mut Rng, data: &[u8], units: &[usize]) -> Vec<u8> {
    let mut m = data.to_vec();
    match rng.below(6) {
        0 => {
            for _ in 0..1 + rng.below(8) {
                let at = rng.below(m.len());
                m[at] = rng.next() as u8;
            }
        }
        1 => {
            for _ in 0..1 + rng.below(16) {
                let at = rng.below(m.len());
                m[at] ^= 1 << rng.below(8);
            }
        }
        2 => {
            let start = units[rng.below(units.len())];
            let at = (start + rng.below(12)).min(m.len() - 1);
            m[at] = rng.next() as u8;
        }
        3 => {
            let at = rng.below(m.len());
            let n = 1 + rng.below(64);
            if rng.below(2) == 0 {
                m.drain(at..(at + n).min(m.len()));
            } else {
                let bytes: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
                m.splice(at..at, bytes);
            }
        }
        4 => {
            let codes = [0x00, 0x01, 0x2F, 0xAF, 0xB3, 0xB5, 0xB8, 0xB7];
            let at = rng.below(m.len());
            let mut code = vec![0, 0, 1, codes[rng.below(codes.len())]];
            code.extend((0..rng.below(8)).map(|_| rng.next() as u8));
            m.splice(at..at, code);
        }
        _ => {
            let n = 1 + rng.below(2048.min(m.len() - 1));
            let from = rng.below(m.len() - n);
            let to = rng.below(m.len() - n);
            let bytes = m[from..from + n].to_vec();
            m[to..to + n].copy_from_slice(&bytes);
        }
    }
    m
}

#[test]
fn never_panics_on_mutations() {
    let units: Vec<usize> = video_of(FIXTURE)
        .index
        .units
        .iter()
        .map(|u| u.range.start)
        .collect();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut decoded, mut refused) = (0, 0);
    for run in 0..400 {
        let m = mutate(&mut rng, FIXTURE, &units);
        let Ok(video) = index_video(m, None, &TimingHints::default()) else {
            continue;
        };
        let Ok(mut d) = Mpeg2Decoder::new(&video, None) else {
            refused += 1;
            continue;
        };
        let n = video.index.frames() as u32;
        // In order for half the runs, at random for the others.
        for k in 0..n.min(24) {
            let target = if run % 2 == 0 {
                k
            } else {
                rng.below(n as usize) as u32
            };
            if let Ok(f) = d.frame(&video, target) {
                assert_eq!(f.present, target);
                assert!(f.width <= MAX_MPEG2_SIZE.0 && f.height <= MAX_MPEG2_SIZE.1);
                if k == 0 {
                    let _ = f.to_rgba(&video.index.color_space());
                }
            }
        }
        decoded += 1;
    }
    assert!(decoded > 100, "{decoded} runs decoded, {refused} refused");
}
