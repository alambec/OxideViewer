//! Times MPEG-2 decoding by `video::Mpeg2Decoder` (BF-13 task 7).
//!
//! `cargo run --release -p oxideviewer-core --example mpeg2_timing -- [--iterations N] [file…]`
//! decodes the fixture `tests/fixtures/video/mpeg2-mpml.m2v` (192 × 144) and each file given (an
//! MPEG-2 elementary, program or transport stream, or a DICOM Part 10 file whose Pixel Data
//! holds one), and prints, per stream, the median and 95th percentile in ms of:
//!
//! - `play`: one frame after the other (`frame(p)` for p = 0, 1, …), per frame;
//! - `seek`: a frame at random from a fresh state each time (restart from its key);
//! - `rgba`: the conversion of a frame to RGBA.

use std::time::Instant;

use oxideviewer_core::video::{Mpeg2Decoder, TimingHints, Video, encapsulated_stream, index_video};

fn percentiles(mut ms: Vec<f64>) -> (f64, f64) {
    ms.sort_by(f64::total_cmp);
    let at = |q: f64| ms[((ms.len() as f64 - 1.0) * q).round() as usize];
    (at(0.5), at(0.95))
}

fn load(path: &str) -> Video {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let stream = if bytes.get(128..132) == Some(b"DICM") {
        encapsulated_stream(bytes).expect("Part 10").stream
    } else {
        bytes
    };
    index_video(stream, None, &TimingHints::default()).expect("index")
}

fn time(name: &str, video: &Video, iterations: usize) {
    let frames = video.index.frames() as u32;
    let (w, h) = video.index.visible;
    let color = video.index.color_space();
    let mut play = Vec::new();
    let mut rgba = Vec::new();
    let mut concealed = 0;
    for _ in 0..iterations {
        let mut d = Mpeg2Decoder::new(video, None).expect("checked");
        for p in 0..frames {
            let t = Instant::now();
            let f = d.frame(video, p).expect("decoded");
            play.push(t.elapsed().as_secs_f64() * 1e3);
            if p % 8 == 0 {
                let t = Instant::now();
                std::hint::black_box(f.to_rgba(&color));
                rgba.push(t.elapsed().as_secs_f64() * 1e3);
            }
        }
        concealed = d.concealed_slices();
    }
    let mut seek = Vec::new();
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..(iterations * 16).max(32) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let mut d = Mpeg2Decoder::new(video, None).expect("checked");
        let t = Instant::now();
        d.frame(video, (x % u64::from(frames)) as u32)
            .expect("decoded");
        seek.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let (pm, p95) = percentiles(play);
    let (sm, s95) = percentiles(seek);
    let (rm, r95) = percentiles(rgba);
    println!(
        "{name}: {w} × {h}, {frames} frames, {concealed} concealed slices\n  \
         play {pm:.3} ms (p95 {p95:.3}), seek {sm:.3} ms (p95 {s95:.3}), rgba {rm:.3} ms (p95 {r95:.3})"
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut iterations = 20;
    let mut files = Vec::new();
    while let Some(a) = args.next() {
        if a == "--iterations" {
            iterations = args.next().and_then(|n| n.parse().ok()).unwrap_or(20);
        } else {
            files.push(a);
        }
    }
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/video/mpeg2-mpml.m2v"
    );
    time("mpeg2-mpml.m2v", &load(fixture), iterations);
    for f in files {
        time(&f, &load(&f), iterations.div_ceil(4));
    }
}
