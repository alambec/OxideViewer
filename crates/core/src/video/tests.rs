//! Tests of `core::video` on the fixtures of `tests/fixtures/video/`
//! (against what ffprobe and ffmpeg's header parser read of them,
//! `PROBE.json`) and on synthetic streams.

use super::*;
use serde_json::Value;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../tests/fixtures/video/", $name)).as_slice()
    };
}

const FIXTURES: [(&str, &[u8]); 8] = [
    ("h264-baseline.h264", fixture!("h264-baseline.h264")),
    ("h264-cropped.h264", fixture!("h264-cropped.h264")),
    ("h264-high-b.h264", fixture!("h264-high-b.h264")),
    ("h264-high-vfr.mp4", fixture!("h264-high-vfr.mp4")),
    ("h264-high.ts", fixture!("h264-high.ts")),
    ("h264-main.mp4", fixture!("h264-main.mp4")),
    ("hevc-main.hevc", fixture!("hevc-main.hevc")),
    ("mpeg2-mpml.m2v", fixture!("mpeg2-mpml.m2v")),
];

fn probe() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/video/PROBE.json")).unwrap()
}

fn bytes_of(name: &str) -> &'static [u8] {
    FIXTURES.iter().find(|(n, _)| *n == name).unwrap().1
}

fn index(name: &str) -> Video {
    index_video(bytes_of(name).to_vec(), None, &TimingHints::default()).unwrap()
}

fn u(v: &Value) -> u64 {
    v.as_u64().unwrap()
}

// ---------------------------------------------------------------------
// Syntaxes and candidates

#[test]
fn video_syntaxes_and_their_codecs() {
    let s = video_syntax("1.2.840.10008.1.2.4.102.1").unwrap();
    assert_eq!((s.codec, s.fragmentable), (VideoCodec::H264, true));
    assert!(
        !video_syntax("1.2.840.10008.1.2.4.103")
            .unwrap()
            .fragmentable
    );
    assert_eq!(
        video_syntax("1.2.840.10008.1.2.4.100").unwrap().codec,
        VideoCodec::Mpeg2
    );
    assert_eq!(
        video_syntax("1.2.840.10008.1.2.4.105").unwrap().stereo,
        Stereo::FramePacked
    );
    assert_eq!(
        video_syntax("1.2.840.10008.1.2.4.106.1").unwrap().stereo,
        Stereo::Mvc
    );
    let hevc = video_syntax("1.2.840.10008.1.2.4.108").unwrap();
    assert_eq!((hevc.codec, hevc.fragmentable), (VideoCodec::Hevc, true));
    // No fragmentable variant of HEVC, nor of a still image syntax.
    assert!(!is_video_syntax("1.2.840.10008.1.2.4.107.1"));
    assert!(!is_video_syntax("1.2.840.10008.1.2.4.50"));
    assert!(!is_video_syntax("1.2.840.10008.1.2.4.201"));
    assert!(!is_video_syntax("1.2.840.10008.1.2.4.10"));
    assert!(is_video_syntax("1.2.840.10008.1.2.4.104\0"));
}

fn meta(extra: serde_json::Value) -> InstanceMeta {
    let mut v = serde_json::json!({
        "0020000D": {"vr": "UI", "Value": ["1"]},
        "0020000E": {"vr": "UI", "Value": ["2"]},
        "00080018": {"vr": "UI", "Value": ["3"]},
        "00280010": {"vr": "US", "Value": [144]},
        "00280011": {"vr": "US", "Value": [192]},
        "00280100": {"vr": "US", "Value": [8]},
        "00280002": {"vr": "US", "Value": [3]},
        "00280004": {"vr": "CS", "Value": ["RGB"]}
    });
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
}

#[test]
fn candidate_without_syntax() {
    use serde_json::json;
    // The syntax decides when the metadata give it.
    let h264 = meta(json!({"00083002": {"vr": "UI", "Value": ["1.2.840.10008.1.2.4.102"]}}));
    assert!(matches!(
        video_candidate(&h264),
        Some(VideoCandidate::Syntax(VideoSyntax {
            codec: VideoCodec::H264,
            ..
        }))
    ));
    let jpeg = meta(json!({
        "00020010": {"vr": "UI", "Value": ["1.2.840.10008.1.2.4.50"]},
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1.1"]}
    }));
    assert_eq!(video_candidate(&jpeg), None);
    // Orthanc gives none: the SOP class, the photometric interpretation,
    // the lossy method.
    let class =
        meta(json!({"00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.4.1"]}}));
    assert_eq!(video_candidate(&class), Some(VideoCandidate::SopClass));
    let ybr = meta(json!({
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.7.4"]},
        "00280004": {"vr": "CS", "Value": ["YBR_PARTIAL_420"]}
    }));
    assert_eq!(video_candidate(&ybr), Some(VideoCandidate::Photometric));
    // The method of a multi-frame image of another class (an ultrasound
    // clip in H.264 or HEVC).
    let method = meta(json!({
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.3.1"]},
        "00280008": {"vr": "IS", "Value": [120]},
        "00282114": {"vr": "CS", "Value": ["ISO_23008_2"]}
    }));
    assert_eq!(
        video_candidate(&method),
        Some(VideoCandidate::LossyMethod(VideoCodec::Hevc))
    );
    // A still photograph of an endoscope.
    let still = meta(json!({
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1"]},
        "00282114": {"vr": "CS", "Value": ["ISO_10918_1"]}
    }));
    assert!(!is_video_candidate(&still));
}

#[test]
fn a_still_captured_from_a_video_is_no_video() {
    use serde_json::json;
    // A JPEG frame grabbed from an H.264 endoscopy: the last method is the
    // compression the pixels have now (PS3.3 C.7.6.1.1.5).
    let grabbed = meta(json!({
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1"]},
        "00282114": {"vr": "CS", "Value": ["ISO_14496_10", "ISO_10918_1"]}
    }));
    assert_eq!(video_candidate(&grabbed), None);
    // A still image class never is one, whatever its method says.
    let still = meta(json!({
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1"]},
        "00282114": {"vr": "CS", "Value": ["ISO_14496_10"]}
    }));
    assert_eq!(video_candidate(&still), None);
    // Nor a single frame of an unnamed class.
    let single = meta(json!({"00282114": {"vr": "CS", "Value": ["ISO_14496_10"]}}));
    assert_eq!(video_candidate(&single), None);
    // A multi-frame image recompressed in JPEG from its video.
    let clip = meta(json!({
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.3.1"]},
        "00280008": {"vr": "IS", "Value": [120]},
        "00282114": {"vr": "CS", "Value": ["ISO_14496_10", "ISO_10918_1"]}
    }));
    assert_eq!(video_candidate(&clip), None);
    // The same clip still in H.264 (the last value).
    let h264 = meta(json!({
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.3.1"]},
        "00280008": {"vr": "IS", "Value": [120]},
        "00282114": {"vr": "CS", "Value": ["ISO_10918_1", "ISO_14496_10"]}
    }));
    assert_eq!(
        video_candidate(&h264),
        Some(VideoCandidate::LossyMethod(VideoCodec::H264))
    );
    // A video class or YBR_PARTIAL_420 needs no method.
    let class = meta(json!({
        "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.77.1.1.1"]},
        "00282114": {"vr": "CS", "Value": ["ISO_14496_10", "ISO_10918_1"]}
    }));
    assert_eq!(video_candidate(&class), Some(VideoCandidate::SopClass));
}

// ---------------------------------------------------------------------
// Containers and streams

#[test]
fn detects_each_container() {
    let p = probe();
    for (name, bytes) in FIXTURES {
        let expected = match p["streams"][name]["container"].as_str().unwrap() {
            "annexb" => Container::AnnexB,
            "mpegts" => Container::MpegTs,
            "mp4" => Container::Mp4,
            "mpeg2-es" => Container::Mpeg2Es,
            other => panic!("{other}"),
        };
        assert_eq!(detect_container(bytes), Some(expected), "{name}");
        assert_eq!(index(name).index.container, expected, "{name}");
    }
    // A program stream (pack header), and what is no video.
    assert_eq!(
        detect_container(&[0, 0, 1, 0xBA, 0x44, 0, 4, 0, 4, 1, 1, 0x89, 0xC3, 0xF8]),
        Some(Container::MpegPs)
    );
    assert_eq!(detect_container(b"%PDF-1.7"), None);
    assert_eq!(detect_container(&[0xFF, 0xD8, 0xFF, 0xE0]), None);
    assert_eq!(detect_container(&[]), None);
    assert_eq!(
        index_video(b"%PDF-1.7".to_vec(), None, &TimingHints::default()).unwrap_err(),
        VideoError::UnknownContainer
    );
}

/// An MP4 box.
fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut b = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(payload);
    b
}

#[test]
fn fragmented_mp4_is_refused() {
    let mut file = mp4_box(b"ftyp", b"iso5\0\0\0\0iso5dash");
    file.extend(mp4_box(
        b"moov",
        &mp4_box(b"mvex", &mp4_box(b"trex", &[0; 24])),
    ));
    file.extend(mp4_box(b"moof", &mp4_box(b"mfhd", &[0; 8])));
    file.extend(mp4_box(b"mdat", &[0; 16]));
    assert_eq!(detect_container(&file), Some(Container::Mp4));
    assert_eq!(
        index_video(file, None, &TimingHints::default()).unwrap_err(),
        VideoError::FragmentedMp4
    );
    // An MP4 cut before its moov.
    let vfr = bytes_of("h264-high-vfr.mp4");
    let cut = vfr[..vfr.len() - 200].to_vec();
    assert_eq!(
        index_video(cut, None, &TimingHints::default()).unwrap_err(),
        VideoError::NoMovieBox
    );
}

/// A Part 10 file (Explicit VR Little Endian data set) of syntax `uid`
/// whose Pixel Data has `fragments` (after an empty Basic Offset Table),
/// with elements before it that the walk must skip: a sequence of
/// undefined length holding an item of undefined length with a `UN` of
/// undefined length (implicit VR inside), and a defined-length sequence.
fn part10(uid: &str, fragments: &[&[u8]], total_length: Option<u64>) -> Vec<u8> {
    fn element(out: &mut Vec<u8>, group: u16, elem: u16, vr: &[u8; 2], value: &[u8]) {
        out.extend_from_slice(&group.to_le_bytes());
        out.extend_from_slice(&elem.to_le_bytes());
        out.extend_from_slice(vr);
        if matches!(vr, b"OB" | b"SQ" | b"UN" | b"UV") {
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
        } else {
            out.extend_from_slice(&(value.len() as u16).to_le_bytes());
        }
        out.extend_from_slice(value);
    }
    fn tag(out: &mut Vec<u8>, group: u16, elem: u16, len: u32) {
        out.extend_from_slice(&group.to_le_bytes());
        out.extend_from_slice(&elem.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    let mut f = vec![0u8; 128];
    f.extend_from_slice(b"DICM");
    let mut uid = uid.as_bytes().to_vec();
    if uid.len() % 2 == 1 {
        uid.push(0);
    }
    element(&mut f, 2, 0x0001, b"OB", &[0, 1]);
    element(&mut f, 2, 0x0010, b"UI", &uid);
    element(
        &mut f,
        0x0008,
        0x0016,
        b"UI",
        b"1.2.840.10008.5.1.4.1.1.77.1.1.1\0",
    );
    // (0008,1115) SQ, undefined length: an item of undefined length with a
    // (0009,0010) UN of undefined length, implicit inside.
    f.extend_from_slice(&[0x08, 0, 0x15, 0x11]);
    f.extend_from_slice(b"SQ\0\0");
    f.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    tag(&mut f, 0xFFFE, 0xE000, 0xFFFF_FFFF);
    f.extend_from_slice(&[0x09, 0, 0x10, 0]);
    f.extend_from_slice(b"UN\0\0");
    f.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    tag(&mut f, 0xFFFE, 0xE000, 0xFFFF_FFFF);
    // Implicit: (0010,0010) with a length of 4.
    tag(&mut f, 0x0010, 0x0010, 4);
    f.extend_from_slice(b"AB^C");
    tag(&mut f, 0xFFFE, 0xE00D, 0);
    tag(&mut f, 0xFFFE, 0xE0DD, 0);
    tag(&mut f, 0xFFFE, 0xE00D, 0);
    tag(&mut f, 0xFFFE, 0xE0DD, 0);
    // A sequence of defined length, with a Pixel Data inside an item (an
    // icon) that is not the instance's.
    let mut icon = Vec::new();
    element(&mut icon, 0x7FE0, 0x0010, b"OB", &[1, 2, 3, 4]);
    let mut item = Vec::new();
    tag(&mut item, 0xFFFE, 0xE000, icon.len() as u32);
    item.extend(icon);
    element(&mut f, 0x0088, 0x0200, b"SQ", &item);
    if let Some(total) = total_length {
        element(&mut f, 0x7FE0, 0x0003, b"UV", &total.to_le_bytes());
    }
    f.extend_from_slice(&[0xE0, 0x7F, 0x10, 0x00]);
    f.extend_from_slice(b"OB\0\0");
    f.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    tag(&mut f, 0xFFFE, 0xE000, 0);
    for fragment in fragments {
        let mut fragment = fragment.to_vec();
        if fragment.len() % 2 == 1 {
            fragment.push(0);
        }
        tag(&mut f, 0xFFFE, 0xE000, fragment.len() as u32);
        f.extend(fragment);
    }
    tag(&mut f, 0xFFFE, 0xE0DD, 0);
    f
}

#[test]
fn stream_from_part10() {
    let ts = bytes_of("h264-high.ts");
    let file = part10("1.2.840.10008.1.2.4.102", &[ts], None);
    let v = encapsulated_stream(file).unwrap();
    assert_eq!(v.transfer_syntax, "1.2.840.10008.1.2.4.102");
    assert_eq!((v.fragments, v.truncated), (1, false));
    assert_eq!(v.stream, ts);
    // An odd stream: its padding byte stays, unless the total length cuts
    // it; the index is the same.
    let hevc = bytes_of("hevc-main.hevc");
    let odd = &hevc[..hevc.len() - 1];
    let padded = encapsulated_stream(part10("1.2.840.10008.1.2.4.107", &[odd], None)).unwrap();
    assert_eq!(padded.stream.len(), odd.len() + 1);
    let cut = encapsulated_stream(part10(
        "1.2.840.10008.1.2.4.107",
        &[odd],
        Some(odd.len() as u64),
    ))
    .unwrap();
    assert_eq!(cut.stream, odd);
    // Not a video syntax, not Part 10, native pixel data.
    assert_eq!(
        encapsulated_stream(part10("1.2.840.10008.1.2.4.50", &[ts], None)).unwrap_err(),
        VideoError::NotVideoSyntax("1.2.840.10008.1.2.4.50".into())
    );
    assert!(matches!(
        encapsulated_stream(ts.to_vec()),
        Err(VideoError::Part10(_))
    ));
    // Cut inside a fragment: what came, said.
    let mut file = part10("1.2.840.10008.1.2.4.102", &[ts], None);
    file.truncate(file.len() - 1000);
    let v = encapsulated_stream(file).unwrap();
    assert!(v.truncated);
    assert_eq!(v.stream, &ts[..v.stream.len()]);
}

/// An Icon Image Sequence of undefined length whose item holds an
/// encapsulated Pixel Data (undefined length), `depth` sequences deep, its
/// fragment made of bytes that read as a sequence delimiter.
fn encapsulated_icon(depth: usize) -> Vec<u8> {
    let tag = |out: &mut Vec<u8>, group: u16, elem: u16, len: u32| {
        out.extend_from_slice(&group.to_le_bytes());
        out.extend_from_slice(&elem.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    };
    let sequence = |out: &mut Vec<u8>, group: u16, elem: u16, vr: &[u8; 2]| {
        out.extend_from_slice(&group.to_le_bytes());
        out.extend_from_slice(&elem.to_le_bytes());
        out.extend_from_slice(vr);
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    };
    let mut f = Vec::new();
    for _ in 1..depth {
        // (0040,0275) Request Attributes Sequence, an item of undefined length.
        sequence(&mut f, 0x0040, 0x0275, b"SQ");
        tag(&mut f, 0xFFFE, 0xE000, 0xFFFF_FFFF);
    }
    sequence(&mut f, 0x0088, 0x0200, b"SQ");
    tag(&mut f, 0xFFFE, 0xE000, 0xFFFF_FFFF);
    // (0028,0010) Rows US 64.
    f.extend_from_slice(&[0x28, 0, 0x10, 0, b'U', b'S', 2, 0, 64, 0]);
    sequence(&mut f, 0x7FE0, 0x0010, b"OB");
    tag(&mut f, 0xFFFE, 0xE000, 0);
    let fragment = [0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0, 0xFF, 0xD9, 0xFE, 0xFF];
    tag(&mut f, 0xFFFE, 0xE000, fragment.len() as u32);
    f.extend_from_slice(&fragment);
    tag(&mut f, 0xFFFE, 0xE0DD, 0);
    tag(&mut f, 0xFFFE, 0xE00D, 0);
    tag(&mut f, 0xFFFE, 0xE0DD, 0);
    for _ in 1..depth {
        tag(&mut f, 0xFFFE, 0xE00D, 0);
        tag(&mut f, 0xFFFE, 0xE0DD, 0);
    }
    f
}

#[test]
fn an_encapsulated_icon_is_skipped() {
    let ts = bytes_of("h264-high.ts");
    for depth in [1, 3] {
        let mut file = part10("1.2.840.10008.1.2.4.102", &[ts], None);
        // Before the instance's Pixel Data (the only one of undefined length).
        let header = [
            0xE0, 0x7F, 0x10, 0x00, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        let at = file
            .windows(header.len())
            .position(|w| w == header)
            .unwrap();
        file.splice(at..at, encapsulated_icon(depth));
        let v = encapsulated_stream(file).unwrap();
        assert_eq!((v.fragments, v.truncated), (1, false), "depth {depth}");
        assert_eq!(v.stream, ts, "depth {depth}");
    }
}

#[test]
fn stream_from_fragments_in_order() {
    let data = bytes_of("h264-high-b.h264");
    let (a, rest) = data.split_at(1000);
    let (b, c) = rest.split_at(2000);
    // A Part 10 file of three fragments (`.1`).
    let v = encapsulated_stream(part10("1.2.840.10008.1.2.4.102.1", &[a, b, c], None)).unwrap();
    assert_eq!(v.fragments, 3);
    // The last fragment had an odd length: one padding byte.
    assert_eq!(&v.stream[..data.len()], data);
    assert!(v.stream.len() - data.len() <= 1);
    // Fragments received apart, cut at the total length.
    assert_eq!(
        join_fragments(
            vec![a.to_vec(), b.to_vec(), [c, &[0]].concat()],
            Some(data.len() as u64)
        ),
        data
    );
    // Orthanc's bulk data parts: the empty Basic Offset Table, then one
    // part per fragment.
    let parts = vec![Vec::new(), a.to_vec(), b.to_vec(), c.to_vec()];
    assert_eq!(join_bulk_parts(parts), data);
    // A Basic Offset Table with offsets.
    let bot = [0u32, 1000].iter().flat_map(|o| o.to_le_bytes()).collect();
    assert_eq!(
        join_bulk_parts(vec![bot, a.to_vec(), [b, c].concat()]),
        data
    );
    // The encapsulated value itself in one part.
    let mut value = Vec::new();
    for f in [&[][..], a, b, c] {
        value.extend_from_slice(&[0xFE, 0xFF, 0x00, 0xE0]);
        value.extend_from_slice(&(f.len() as u32).to_le_bytes());
        value.extend_from_slice(f);
    }
    value.extend_from_slice(&[0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
    assert_eq!(join_bulk_parts(vec![value]), data);
    // An Annex B stream whose first fragment starts with a zero byte before
    // its start code (`00 00 00 00 01`, a multiple of 4 bytes long): no
    // Basic Offset Table (as many offsets as bytes / 4, more than parts).
    let first = [&[0u8][..], &a[..a.len() - 1]].concat();
    assert_eq!(first.len() % 4, 0);
    assert_eq!(&first[..5], &[0, 0, 0, 0, 1]);
    assert_eq!(
        join_bulk_parts(vec![first.clone(), b.to_vec(), c.to_vec()]),
        [&first[..], b, c].concat()
    );
    // Nor offsets that decrease, or past the parts that follow.
    let decreasing: Vec<u8> = [0u32, 1008, 8]
        .iter()
        .flat_map(|o| o.to_le_bytes())
        .collect();
    let parts = vec![decreasing.clone(), a.to_vec(), b.to_vec(), c.to_vec()];
    assert_eq!(join_bulk_parts(parts), [&decreasing[..], data].concat());
    let past: Vec<u8> = [0u32, 1_000_000]
        .iter()
        .flat_map(|o| o.to_le_bytes())
        .collect();
    let parts = vec![past.clone(), a.to_vec(), [b, c].concat()];
    assert_eq!(join_bulk_parts(parts), [&past[..], data].concat());
    // The stream indexes the same as the fixture.
    let joined = index_video(v.stream, None, &TimingHints::default()).unwrap();
    assert_eq!(joined.index.units.len(), 48);
}

// ---------------------------------------------------------------------
// Parameter sets

#[test]
fn sps_gives_size_profile_level_and_codec_string() {
    let p = probe();
    for (name, _) in FIXTURES {
        let s = &p["streams"][name];
        let f = &s["ffprobe"];
        let v = index(name).index;
        let codec = s["codec_string"]
            .as_str()
            .or(s["rfc6381_mpeg2"].as_str())
            .unwrap();
        assert_eq!(v.codec_string, codec, "{name}");
        assert_eq!(
            v.visible,
            (u(&f["width"]) as u32, u(&f["height"]) as u32),
            "{name}"
        );
        assert_eq!(
            v.coded,
            (u(&f["coded_width"]) as u32, u(&f["coded_height"]) as u32),
            "{name}"
        );
        assert_eq!(v.display(), v.visible, "{name}: square pixels");
        let seq = &s["sequence"];
        let (profile, level) = match v.codec {
            VideoCodec::H264 => (u(&seq["profile_idc"]), u(&seq["level_idc"])),
            VideoCodec::Hevc => (u(&seq["general_profile_idc"]), u(&seq["general_level_idc"])),
            VideoCodec::Mpeg2 => (u(&seq["profile"]), u(&seq["level"])),
        };
        assert_eq!(
            (u64::from(v.profile), u64::from(v.level)),
            (profile, level),
            "{name}"
        );
        assert_eq!((v.bit_depth, v.chroma_format), (8, 1), "{name}");
    }
    let cropped = index("h264-cropped.h264").index;
    assert_eq!((cropped.coded, cropped.visible), ((192, 144), (190, 142)));
}

#[test]
fn hevc_codec_string_of_the_index() {
    let v = index("hevc-main.hevc").index;
    assert_eq!(v.codec, VideoCodec::Hevc);
    assert_eq!(v.codec_string, "hev1.1.6.L60.90");
    assert_eq!(v.description, None);
}

#[test]
fn mp4_gives_its_configuration_record() {
    for name in ["h264-main.mp4", "h264-high-vfr.mp4"] {
        let v = index(name);
        let avcc = v.index.description.as_ref().expect("avcC");
        assert_eq!(avcc[0], 1, "{name}");
        // Chunks are length-prefixed NAL units: an IDR after an SEI.
        let first = v.chunk(0);
        let len = u32::from_be_bytes(first[..4].try_into().unwrap()) as usize;
        assert_eq!(first[4] & 0x1F, 6, "{name}");
        assert_eq!(first[4 + len + 4] & 0x1F, 5, "{name}");
        // A key chunk of an MP4 is never given parameter sets.
        assert_eq!(v.key_chunk(12).as_ref(), v.chunk(12), "{name}");
    }
}

#[test]
fn vui_colour_and_its_defaults() {
    let bt601 = ColorSpace {
        primaries: "smpte170m",
        transfer: "smpte170m",
        matrix: "smpte170m",
        full_range: false,
        from_stream: true,
    };
    for (name, _) in FIXTURES {
        let v = index(name).index;
        if name == "h264-baseline.h264" {
            assert_eq!(v.color, VideoColor::default(), "{name}");
            assert_eq!(
                v.color_space(),
                ColorSpace {
                    from_stream: false,
                    ..bt601
                }
            );
        } else if name == "mpeg2-mpml.m2v" {
            // No range flag in MPEG-2: limited, defaulted.
            assert_eq!(v.color.matrix, Some(6));
            assert_eq!(
                v.color_space(),
                ColorSpace {
                    from_stream: false,
                    ..bt601
                }
            );
        } else {
            assert_eq!(v.color_space(), bt601, "{name}");
        }
    }
    // Untagged from 720 lines: BT.709.
    let hd = VideoColor::default().color_space(720);
    assert_eq!(
        (hd.primaries, hd.matrix, hd.full_range),
        ("bt709", "bt709", false)
    );
    // Unspecified (2) or unknown to WebCodecs: defaulted field by field.
    let mixed = VideoColor {
        primaries: Some(9),
        transfer: Some(2),
        matrix: Some(9),
        full_range: Some(true),
    }
    .color_space(1080);
    assert_eq!(
        (
            mixed.primaries,
            mixed.transfer,
            mixed.matrix,
            mixed.full_range,
            mixed.from_stream
        ),
        ("bt2020", "bt709", "bt2020-ncl", true, false)
    );
}

// ---------------------------------------------------------------------
// Index

#[test]
fn index_counts_every_frame() {
    let p = probe();
    for (name, _) in FIXTURES {
        let s = &p["streams"][name];
        let units = s["units"].as_array().unwrap();
        let v = index(name);
        let index = &v.index;
        assert_eq!(index.frames(), 48, "{name}");
        assert_eq!(index.units.len(), units.len(), "{name}");
        for (unit, expected) in index.units.iter().zip(units) {
            let d = unit.decode as usize;
            assert_eq!(unit.key, expected["key"].as_bool().unwrap(), "{name} {d}");
            assert_eq!(
                unit.range.len() as u64,
                u(&expected["bytes"]),
                "{name} {d}: same bytes as ffmpeg's packet"
            );
            if index.codec != VideoCodec::Mpeg2 || index.container != Container::Mp4 {
                let kind = match expected["type"].as_str().unwrap() {
                    "I" => PictureKind::I,
                    "P" => PictureKind::P,
                    "B" => PictureKind::B,
                    _ => PictureKind::Unknown,
                };
                if index.container != Container::Mp4 {
                    assert_eq!(unit.kind, kind, "{name} {d}");
                }
            }
        }
        // Units cover the data without overlap.
        for w in index.units.windows(2) {
            assert!(w[0].range.end <= w[1].range.start || index.container == Container::Mp4);
        }
        assert!(
            index
                .notes
                .iter()
                .all(|n| !matches!(n, VideoNote::Truncated { .. }))
        );
    }
}

#[test]
fn presentation_order_from_poc_matches_ffprobe() {
    let p = probe();
    for name in [
        "h264-baseline.h264",
        "h264-high-b.h264",
        "h264-cropped.h264",
        "hevc-main.hevc",
        "mpeg2-mpml.m2v",
    ] {
        let units = p["streams"][name]["units"].as_array().unwrap().clone();
        let v = index(name).index;
        let present: Vec<u64> = v.units.iter().map(|u| u64::from(u.present)).collect();
        let expected: Vec<u64> = units.iter().map(|x| u(&x["present"])).collect();
        assert_eq!(present, expected, "{name}");
        // The presentation table is the inverse.
        for (p, &d) in v.presentation.iter().enumerate() {
            assert_eq!(v.units[d as usize].present as usize, p);
        }
        // Times follow the stream's frame rate: 25 fps.
        assert_eq!(v.timing, TimingSource::Stream, "{name}");
        assert_eq!(v.frame_duration_us, 40_000.0, "{name}");
        assert_eq!(v.frame(47).unwrap().time_us, 47 * 40_000, "{name}");
    }
    // The B pyramid: decoding I0 P4 B2 B1 B3, an IDR every 12.
    let v = index("h264-high-b.h264").index;
    let first: Vec<u32> = v.units[..5].iter().map(|u| u.present).collect();
    assert_eq!(first, [0, 4, 2, 1, 3]);
    assert_eq!(v.reorder_depth, 2);
}

#[test]
fn presentation_order_from_pts_in_ts() {
    let p = probe();
    let units = p["streams"]["h264-high.ts"]["units"]
        .as_array()
        .unwrap()
        .clone();
    let v = index("h264-high.ts").index;
    assert_eq!(v.timing, TimingSource::Container);
    let first_pts = units.iter().map(|x| u(&x["pts"])).min().unwrap();
    for (unit, expected) in v.units.iter().zip(&units) {
        assert_eq!(u64::from(unit.present), u(&expected["present"]));
        let pts = u(&expected["pts"]);
        assert_eq!(
            unit.time_us,
            ((pts - first_pts) * 1_000_000 / 90_000) as i64
        );
    }
    assert_eq!(v.frame_duration_us, 40_000.0);
    assert_eq!(v.notes, [VideoNote::IgnoredTracks { audio: 1, other: 0 }]);
}

#[test]
fn mp4_order_and_variable_frame_rate() {
    let p = probe();
    for name in ["h264-main.mp4", "h264-high-vfr.mp4"] {
        let s = &p["streams"][name];
        let scale: f64 = s["ffprobe"]["time_base"]
            .as_str()
            .unwrap()
            .split('/')
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let units = s["units"].as_array().unwrap();
        let first = units
            .iter()
            .map(|u| u["pts"].as_i64().unwrap())
            .min()
            .unwrap();
        let v = index(name).index;
        assert_eq!(v.timing, TimingSource::Container, "{name}");
        for (unit, expected) in v.units.iter().zip(units) {
            assert_eq!(u64::from(unit.present), u(&expected["present"]), "{name}");
            let t = (expected["pts"].as_i64().unwrap() - first) as f64 * 1e6 / scale;
            assert_eq!(unit.time_us, t.round() as i64, "{name}");
        }
    }
    // 1201, 1201, 1198 ticks of 1/30000 s in turn: 40.033, 40.033, 39.933 ms.
    let v = index("h264-high-vfr.mp4").index;
    let times: Vec<i64> = (0..4).map(|p| v.frame(p).unwrap().time_us).collect();
    assert_eq!(times, [0, 40_033, 80_067, 120_000]);
    // The mean over the 47 intervals: 15 × 3600 + 1201 + 1201 ticks.
    assert!((v.frame_duration_us - 56_402.0 / 47.0 / 0.03).abs() < 0.01);
    assert_eq!(v.frame_at_time(40_032.0), 0);
    assert_eq!(v.frame_at_time(40_033.0), 1);
    assert_eq!(v.frame_of_timestamp(80_067), Some(2));
    assert_eq!(v.frame_of_timestamp(80_068), None);
    // The AAC track is ignored, and said; none in the other MP4.
    assert_eq!(v.notes, [VideoNote::IgnoredTracks { audio: 1, other: 0 }]);
    assert!(index("h264-main.mp4").index.notes.is_empty());
}

#[test]
fn frame_rate_from_frame_time_then_cine_rate_then_vui() {
    let data = bytes_of("h264-baseline.h264");
    let with = |hints: TimingHints| index_video(data.to_vec(), None, &hints).unwrap().index;
    let all = TimingHints {
        frame_time_ms: Some(50.0),
        cine_rate: Some(10.0),
        frame_time_vector_ms: vec![0.0; 48],
        number_of_frames: Some(48),
    };
    let v = with(all.clone());
    assert_eq!(
        (v.timing, v.frame_duration_us),
        (TimingSource::FrameTime, 50_000.0)
    );
    let v = with(TimingHints {
        frame_time_ms: None,
        ..all.clone()
    });
    assert_eq!(
        (v.timing, v.frame_duration_us),
        (TimingSource::CineRate, 100_000.0)
    );
    // Frame Time Vector: the mean, and each frame's time.
    let mut vector = vec![0.0];
    vector.extend((1..48).map(|k| if k % 2 == 0 { 30.0 } else { 50.0 }));
    let v = with(TimingHints {
        frame_time_vector_ms: vector,
        ..TimingHints::default()
    });
    assert_eq!(v.timing, TimingSource::FrameTimeVector);
    assert_eq!(v.frame(2).unwrap().time_us, 80_000);
    assert_eq!(v.frame(3).unwrap().time_us, 130_000);
    // Implausible values are skipped: the VUI (25 fps).
    let v = with(TimingHints {
        frame_time_ms: Some(0.0),
        cine_rate: Some(-3.0),
        ..TimingHints::default()
    });
    assert_eq!(
        (v.timing, v.frame_duration_us),
        (TimingSource::Stream, 40_000.0)
    );
    // A container's times win over the attributes (FrameTime wrong on real
    // videos).
    let mp4 = index_video(
        bytes_of("h264-main.mp4").to_vec(),
        None,
        &TimingHints {
            frame_time_ms: Some(16.17),
            ..TimingHints::default()
        },
    )
    .unwrap()
    .index;
    assert_eq!(
        (mp4.timing, mp4.frame_duration_us),
        (TimingSource::Container, 40_000.0)
    );
    // Nothing at all: 25 fps, said.
    let stream = synthetic(
        &[(true, 0, None), (false, 1, None), (false, 2, None)],
        2,
        false,
    );
    let v = index_video(stream, None, &TimingHints::default())
        .unwrap()
        .index;
    assert_eq!(v.timing, TimingSource::Default);
    assert!(v.notes.contains(&VideoNote::DefaultFrameRate));
    // NumberOfFrames differs from the index: said, the index decides.
    let v = with(TimingHints {
        number_of_frames: Some(50),
        ..TimingHints::default()
    });
    assert_eq!(v.frames(), 48);
    assert_eq!(
        v.notes,
        [VideoNote::FramesMismatch {
            declared: 50,
            indexed: 48
        }]
    );
}

// ---------------------------------------------------------------------
// Synthetic H.264 streams

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    bits: u32,
}

impl BitWriter {
    fn u(&mut self, v: u32, n: u32) {
        for k in (0..n).rev() {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let bit = ((v >> k) & 1) as u8;
            *self.bytes.last_mut().unwrap() |= bit << (7 - self.bits % 8);
            self.bits += 1;
        }
    }

    fn ue(&mut self, v: u32) {
        let v = v + 1;
        let n = 32 - v.leading_zeros();
        self.u(0, n - 1);
        self.u(v, n);
    }

    fn se(&mut self, v: i32) {
        self.ue(if v > 0 {
            2 * v as u32 - 1
        } else {
            (-2 * v) as u32
        });
    }

    /// rbsp_trailing_bits, then the NAL unit with emulation prevention.
    fn nal(mut self, header: u8) -> Vec<u8> {
        self.u(1, 1);
        while !self.bits.is_multiple_of(8) {
            self.u(0, 1);
        }
        let mut out = vec![header];
        let mut zeros = 0;
        for b in self.bytes {
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            out.push(b);
        }
        out
    }
}

/// A Baseline SPS (192 × 144) with POC type `poc_type` (6-bit LSB for type
/// 0), no VUI.
fn sps(poc_type: u32) -> Vec<u8> {
    let mut w = BitWriter::default();
    w.u(66, 8);
    w.u(0xC0, 8);
    w.u(30, 8);
    w.ue(0);
    w.ue(0); // log2_max_frame_num_minus4: 4 bits
    w.ue(poc_type);
    match poc_type {
        0 => w.ue(2),
        1 => {
            w.u(0, 1);
            w.se(0);
            w.se(0);
            w.ue(0);
        }
        _ => {}
    }
    w.ue(2);
    w.u(0, 1);
    w.ue(11);
    w.ue(8);
    w.u(1, 1); // frame_mbs_only
    w.u(1, 1);
    w.u(0, 1); // no cropping
    w.u(0, 1); // no VUI
    w.nal(0x67)
}

fn pps() -> Vec<u8> {
    let mut w = BitWriter::default();
    w.ue(0);
    w.ue(0);
    w.u(0, 2);
    w.ue(0);
    w.ue(0);
    w.ue(0);
    w.u(0, 3);
    w.se(0);
    w.se(0);
    w.se(0);
    w.u(0b100, 3);
    w.nal(0x68)
}

fn slice(idr: bool, kind: u32, frame_num: u32, poc_lsb: Option<u32>, reference: bool) -> Vec<u8> {
    let mut w = BitWriter::default();
    w.ue(0);
    w.ue(kind + 5);
    w.ue(0);
    w.u(frame_num & 15, 4);
    if idr {
        w.ue(0);
    }
    if let Some(lsb) = poc_lsb {
        w.u(lsb & 63, 6);
    }
    w.u(0xA5A5, 16); // stands for the slice data
    let header = (if reference { 0x60 } else { 0 }) | if idr { 5 } else { 1 };
    w.nal(header)
}

/// An Annex B stream of `pictures` (key, POC LSB or decoding rank,
/// `None`: type 2), parameter sets before the first only (and before every
/// key with `repeat`).
fn synthetic(pictures: &[(bool, u32, Option<u32>)], poc_type: u32, repeat: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut frame_num = 0;
    for (k, &(key, _, lsb)) in pictures.iter().enumerate() {
        if k == 0 || (key && repeat) {
            for nal in [sps(poc_type), pps()] {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend(nal);
            }
        }
        if key {
            frame_num = 0;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        let kind = if key { 2 } else { 0 };
        out.extend(slice(key, kind, frame_num, lsb, true));
        frame_num += 1;
    }
    out
}

#[test]
fn poc_type_1_is_refused() {
    let stream = synthetic(&[(true, 0, None), (false, 1, None)], 1, false);
    assert_eq!(
        index_video(stream, None, &TimingHints::default()).unwrap_err(),
        VideoError::PocType1
    );
    // Type 0 orders by POC, type 2 by decoding.
    let pictures = [
        (true, 0, Some(0)),
        (false, 0, Some(6)),
        (false, 0, Some(2)),
        (false, 0, Some(4)),
        (true, 0, Some(0)),
        (false, 0, Some(2)),
    ];
    let v = index_video(
        synthetic(&pictures, 0, false),
        None,
        &TimingHints::default(),
    )
    .unwrap()
    .index;
    let present: Vec<u32> = v.units.iter().map(|u| u.present).collect();
    assert_eq!(present, [0, 3, 1, 2, 4, 5]);
}

#[test]
fn key_chunk_gives_the_parameter_sets_once_given() {
    let pictures = [
        (true, 0, None),
        (false, 1, None),
        (true, 0, None),
        (false, 1, None),
    ];
    let video = index_video(
        synthetic(&pictures, 2, false),
        None,
        &TimingHints::default(),
    )
    .unwrap();
    let v = &video.index;
    assert_eq!(v.units.len(), 4);
    assert!(v.units[0].parameter_sets && !v.units[2].parameter_sets);
    let mut expected = v.parameter_sets.clone();
    expected.extend_from_slice(video.chunk(2));
    assert_eq!(video.key_chunk(2).as_ref(), expected.as_slice());
    assert_eq!(&v.parameter_sets[..5], &[0, 0, 0, 1, 0x67]);
    // The first key has its own.
    assert_eq!(video.key_chunk(0).as_ref(), video.chunk(0));
}

#[test]
fn mvc_views_are_left_out() {
    // A coded slice extension (NAL 20) and a prefix NAL unit (14) between
    // the base view's units.
    let base = synthetic(&[(true, 0, None), (false, 1, None)], 2, false);
    let mut stream = Vec::new();
    for (k, nal) in annexb::nal_units(&base).enumerate() {
        if k == 2 {
            stream.extend_from_slice(&[0, 0, 0, 1, 0x6E, 0x80, 1, 2]);
        }
        stream.extend_from_slice(&[0, 0, 0, 1]);
        stream.extend_from_slice(&base[nal.payload]);
        stream.extend_from_slice(&[0, 0, 0, 1, 0x74, 0x80, 3, 4]);
    }
    let syntax = video_syntax("1.2.840.10008.1.2.4.106").unwrap();
    let v = index_video(stream, Some(&syntax), &TimingHints::default()).unwrap();
    assert_eq!(v.data, base);
    assert_eq!(v.index.units.len(), 2);
    assert!(v.index.notes.contains(&VideoNote::BaseViewOnly));
}

#[test]
fn units_before_the_first_key_are_left_out() {
    // A stream cut after its first IDR: P pictures, then an IDR.
    let full = synthetic(
        &[
            (true, 0, None),
            (false, 1, None),
            (false, 2, None),
            (true, 0, None),
            (false, 1, None),
        ],
        2,
        true,
    );
    let nals: Vec<_> = annexb::nal_units(&full).collect();
    // SPS, PPS, IDR, P, P, SPS, PPS, IDR, P: from the first P.
    let cut = full[nals[3].start..].to_vec();
    // The P pictures need the parameter sets of the start to be parsed:
    // give them, as a server would keep the first units' headers.
    let mut stream = full[..nals[2].start].to_vec();
    stream.extend_from_slice(&cut);
    let v = index_video(stream, None, &TimingHints::default())
        .unwrap()
        .index;
    assert_eq!(v.units.len(), 2);
    assert!(v.units[0].key);
    assert!(v.notes.contains(&VideoNote::BeforeFirstKey { dropped: 2 }));
    // No key at all.
    let only_p = full[..nals[2].start]
        .iter()
        .chain(&full[nals[3].start..nals[5].start])
        .copied()
        .collect();
    assert_eq!(
        index_video(only_p, None, &TimingHints::default()).unwrap_err(),
        VideoError::NoKeyFrame
    );
}

// ---------------------------------------------------------------------
// Bounds and robustness

#[test]
fn truncated_stream_indexes_complete_units() {
    // A transport stream cut inside a packet: the units of its last PES
    // packet are left out.
    let ts = bytes_of("h264-high.ts");
    let cut = ts[..ts.len() / 2 + 77].to_vec();
    let v = index_video(cut, None, &TimingHints::default())
        .unwrap()
        .index;
    let n = v.units.len();
    assert!(n > 10 && n < 48, "{n}");
    assert!(v.notes.contains(&VideoNote::Truncated { complete: n }));
    let full = index("h264-high.ts").index;
    for (a, b) in v.units.iter().zip(&full.units) {
        assert_eq!((&a.range, a.key), (&b.range, b.key));
    }
    // An MP4 whose moov comes first, cut inside mdat: the samples within.
    let mp4 = bytes_of("h264-main.mp4");
    let cut = mp4[..mp4.len() - 600].to_vec();
    let v = index_video(cut, None, &TimingHints::default())
        .unwrap()
        .index;
    let n = v.units.len();
    assert!(n > 30 && n < 48, "{n}");
    assert!(v.notes.contains(&VideoNote::Truncated { complete: n }));
    // A byte stream cut anywhere indexes the units it holds.
    let annexb = bytes_of("h264-high-b.h264");
    let v = index_video(annexb[..2000].to_vec(), None, &TimingHints::default())
        .unwrap()
        .index;
    assert!(v.units.len() < 48);
}

#[test]
fn refuses_beyond_the_unit_budget() {
    // h264-main.mp4 with a sample size table of MAX_VIDEO_UNITS + 1 samples
    // of 1 byte: refused before anything is allocated for them.
    let mut mp4 = bytes_of("h264-main.mp4").to_vec();
    let at = mp4.windows(4).position(|w| w == b"stsz").unwrap() + 4;
    mp4[at + 4..at + 8].copy_from_slice(&1u32.to_be_bytes());
    mp4[at + 8..at + 12].copy_from_slice(&(MAX_VIDEO_UNITS as u32 + 1).to_be_bytes());
    assert_eq!(
        index_video(mp4, None, &TimingHints::default()).unwrap_err(),
        VideoError::TooManyUnits(MAX_VIDEO_UNITS)
    );
}

/// A small deterministic generator (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn never_panics_on_mutations() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let syntaxes = [
        None,
        video_syntax("1.2.840.10008.1.2.4.102"),
        video_syntax("1.2.840.10008.1.2.4.107"),
    ];
    let mut runs = 0;
    for (name, bytes) in FIXTURES {
        // Every cut.
        for end in (0..bytes.len()).step_by(61) {
            let _ = index_video(bytes[..end].to_vec(), None, &TimingHints::default());
            runs += 1;
        }
        // Mutations of 1 to 8 bytes, the headers most often.
        for k in 0..400 {
            let mut m = bytes.to_vec();
            for _ in 0..1 + rng.next() % 8 {
                let span = if k % 2 == 0 {
                    2048.min(m.len())
                } else {
                    m.len()
                };
                let at = (rng.next() as usize) % span;
                m[at] = rng.next() as u8;
            }
            let syntax = syntaxes[k % 3];
            if let Ok(v) = index_video(m, syntax.as_ref(), &TimingHints::default()) {
                // Whatever came out is usable.
                for p in 0..v.index.frames() {
                    let unit = v.index.frame(p).unwrap();
                    assert!(unit.range.end <= v.data.len(), "{name}");
                    let state = DecoderState::default();
                    if let Some(plan) = plan_seek(&v.index, &state, p as u32) {
                        assert!(plan.units().end as usize <= v.index.units.len());
                    }
                }
                let _ = v.key_chunk(0);
            }
            runs += 1;
        }
    }
    // The Part 10 walk.
    let file = part10(
        "1.2.840.10008.1.2.4.102",
        &[bytes_of("h264-main.mp4")],
        Some(5154),
    );
    for k in 0..2000 {
        let mut m = file.clone();
        if k % 3 == 0 {
            m.truncate((rng.next() as usize) % m.len());
        } else {
            for _ in 0..1 + rng.next() % 4 {
                let at = (rng.next() as usize) % 600.min(m.len());
                m[at] = rng.next() as u8;
            }
        }
        if let Ok(v) = encapsulated_stream(m) {
            let _ = index_video(v.stream, None, &TimingHints::default());
        }
        runs += 1;
    }
    let mut parts = vec![vec![0xFE, 0xFF, 0x00, 0xE0, 0xFF, 0xFF, 0xFF, 0x7F]];
    parts.push(vec![1, 2, 3]);
    let _ = join_bulk_parts(parts);
    let _ = join_bulk_parts(vec![vec![0xFE, 0xFF, 0x00, 0xE0, 4, 0, 0, 0, 1]]);
    assert!(runs > 5000);
}

// ---------------------------------------------------------------------
// Seek plans

/// The decoder state once `plan` is sent and its frames up to `shown`
/// came out.
fn after(plan: &SeekPlan, state: &DecoderState, shown: u32) -> DecoderState {
    DecoderState {
        output: Some(shown),
        ..plan.sent(state)
    }
}

#[test]
fn continue_when_the_next_frame_follows() {
    let v = index("h264-high-b.h264").index;
    let fresh = DecoderState::default();
    let plan = plan_seek(&v, &fresh, 0).unwrap();
    assert_eq!(
        plan,
        SeekPlan::Restart {
            from_key: 0,
            units: 0..3,
            flush: false
        },
        "I0 then the depth of reordering"
    );
    let state = after(&plan, &fresh, 0);
    // Frame 1 is the B decoded fourth.
    let next = plan_seek(&v, &state, 1).unwrap();
    assert_eq!(
        next,
        SeekPlan::Continue {
            units: 3..6,
            flush: false
        }
    );
    let state = after(&next, &state, 1);
    // Frame 2 came already (decoded third): nothing more than the depth.
    assert_eq!(
        plan_seek(&v, &state, 2).unwrap(),
        SeekPlan::Continue {
            units: 6..6,
            flush: false
        }
    );
}

#[test]
fn restart_from_the_previous_key() {
    let v = index("h264-high-b.h264").index;
    let state = DecoderState {
        started_at: Some(0),
        next: 6,
        output: Some(3),
    };
    // Far ahead: from the IDR of frame 24, not through the units between.
    let plan = plan_seek(&v, &state, 30).unwrap();
    let SeekPlan::Restart {
        from_key, units, ..
    } = &plan
    else {
        panic!("{plan:?}");
    };
    assert_eq!(v.units[*from_key as usize].present, 24);
    assert!(v.units[*from_key as usize].key);
    let target = v.frame(30).unwrap().decode;
    assert!(units.contains(&target));
    // Back: from the key before.
    let plan = plan_seek(&v, &state, 2).unwrap();
    assert!(matches!(plan, SeekPlan::Restart { from_key: 0, .. }));
    // Every frame is reached from its key.
    for p in 0..48u32 {
        let plan = plan_seek(&v, &DecoderState::default(), p).unwrap();
        let units = plan.units();
        let SeekPlan::Restart { from_key, .. } = plan else {
            panic!();
        };
        assert!(v.units[from_key as usize].key);
        // Every frame presented up to p since the key is sent.
        for u in &v.units[from_key as usize..] {
            if u.present <= p && u.present >= v.units[from_key as usize].present {
                assert!(units.contains(&u.decode), "{p}: {}", u.decode);
            }
        }
    }
}

#[test]
fn b_frame_target_needs_its_future_reference() {
    let v = index("h264-high-b.h264").index;
    // Frame 1: B decoded at 3, after P4 (decode 1) it refers to.
    let unit = v.frame(1).unwrap();
    assert_eq!((unit.kind, unit.decode), (PictureKind::B, 3));
    let plan = plan_seek(&v, &DecoderState::default(), 1).unwrap();
    assert!(plan.units().contains(&1) && plan.units().contains(&3));
    // The last frame: the stream ends, flush.
    let plan = plan_seek(&v, &DecoderState::default(), 47).unwrap();
    assert!(plan.flush());
    assert_eq!(plan.units().end, 48);
    // HEVC with B pictures too.
    let h = index("hevc-main.hevc").index;
    for p in 0..48u32 {
        let plan = plan_seek(&h, &DecoderState::default(), p).unwrap();
        assert!(plan.units().contains(&h.frame(p as usize).unwrap().decode));
    }
}

#[test]
fn open_gop_restarts_from_the_previous_idr() {
    // MPEG-2, open GOPs: the I of decoding rank 10 is frame 12, the two B
    // decoded after it (frames 10 and 11) refer to the GOP before.
    let v = index("mpeg2-mpml.m2v").index;
    let i = &v.units[10];
    assert_eq!((i.key, i.present), (true, 12));
    let leading = v.frame(10).unwrap();
    assert!(leading.decode > 10);
    assert_eq!(start_key(&v, 10), Some(0));
    assert_eq!(start_key(&v, 12), Some(10));
    let plan = plan_seek(&v, &DecoderState::default(), 11).unwrap();
    assert!(matches!(plan, SeekPlan::Restart { from_key: 0, .. }));
    assert!(plan.units().contains(&v.frame(11).unwrap().decode));
    // A decoder started at the open GOP's I cannot give its leading B.
    let state = DecoderState {
        started_at: Some(10),
        next: 13,
        output: None,
    };
    assert!(matches!(
        plan_seek(&v, &state, 10).unwrap(),
        SeekPlan::Restart { from_key: 0, .. }
    ));
    // H.264 with an I that is no IDR (an open GOP with a recovery point):
    // only the IDR before it is a key.
    let mut stream = Vec::new();
    let mut nal = |n: Vec<u8>| {
        stream.extend_from_slice(&[0, 0, 0, 1]);
        stream.extend(n);
    };
    nal(sps(0));
    nal(pps());
    nal(slice(true, 2, 0, Some(0), true));
    nal(slice(false, 0, 1, Some(2), true));
    nal(slice(false, 2, 2, Some(8), true)); // I, not IDR
    nal(slice(false, 1, 3, Some(4), false));
    nal(slice(false, 1, 3, Some(6), false));
    let v = index_video(stream, None, &TimingHints::default())
        .unwrap()
        .index;
    assert_eq!(v.units[2].kind, PictureKind::I);
    assert!(!v.units[2].key);
    assert_eq!(start_key(&v, 4), Some(0));
    assert_eq!(start_key(&v, 2), Some(0));
}

#[test]
fn plan_after_flush_starts_on_a_key() {
    let v = index("h264-high-b.h264").index;
    let plan = plan_seek(&v, &DecoderState::default(), 47).unwrap();
    let flushed = plan.sent(&DecoderState::default());
    assert_eq!(flushed.started_at, None);
    // The frame after a flush, even the next one: from a key.
    let next = plan_seek(&v, &flushed, 5).unwrap();
    assert!(matches!(next, SeekPlan::Restart { from_key: 0, .. }));
    let state = DecoderState {
        started_at: None,
        next: 5,
        output: Some(4),
    };
    let SeekPlan::Restart {
        from_key, units, ..
    } = plan_seek(&v, &state, 5).unwrap()
    else {
        panic!();
    };
    assert!(v.units[from_key as usize].key);
    assert_eq!(units.start, from_key);
    // Out of the video.
    assert_eq!(plan_seek(&v, &DecoderState::default(), 48), None);
}
