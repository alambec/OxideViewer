//! The core decoder against a presentation state written by highdicom
//! (see `tests/fixtures/pr/README.md`).

use oxideviewer_core::pr::{
    GraphicKind, Justification, LutShape, PrKind, SizeMode, Units, decode_pr,
};

const FIXTURE: &[u8] = include_bytes!("fixtures/pr/highdicom_gsps.dcm");
const IMAGE: &str = "2.25.120734373844362837390295340990466735314";
const IMAGE_SERIES: &str = "2.25.118341739867951599930977896960078828598";

#[test]
fn highdicom_gsps_is_read() {
    let pr = decode_pr(FIXTURE).unwrap();
    assert_eq!(pr.kind, PrKind::Grayscale);
    assert_eq!(pr.label, "HIGHDICOM");
    assert_eq!(pr.description, "GSPS written by highdicom");
    assert_eq!(pr.creator, "Jean Martin");
    assert_eq!(pr.instance_number, Some(1));
    assert!(pr.notices.is_empty(), "{:?}", pr.notices);

    assert_eq!(pr.references.len(), 1);
    assert_eq!(pr.references[0].sop_uid, IMAGE);
    assert_eq!(pr.references[0].series_uid, IMAGE_SERIES);
    assert!(pr.references[0].frames.is_empty());

    assert_eq!(pr.layers.len(), 1);
    let layer = &pr.layers[0];
    assert_eq!((layer.name.as_str(), layer.order), ("NODULE", 1));
    assert_eq!(layer.description, "Nodule");
    let [r, g, b] = layer.colour.expect("a recommended colour");
    assert!(r >= 254 && g >= 254 && b <= 2, "yellow, got {r} {g} {b}");

    assert_eq!(pr.voi.len(), 1);
    let window = pr.voi[0].value.window();
    assert_eq!((window.center, window.width), (40.0, 400.0));
    assert!(pr.voi[0].images.is_empty());
    assert_eq!(pr.presentation_lut, LutShape::Inverse);
    assert!(pr.shutter.is_empty());
    assert!(pr.overlays.is_empty());
    assert_eq!(pr.displayed_areas.len(), 1);
    let area = &pr.displayed_areas[0];
    assert!(area.images.is_empty());
    assert_eq!(area.value.top_left, (1, 1));
    assert_eq!(area.value.bottom_right, (256, 256));
    assert_eq!(area.value.size_mode, SizeMode::ScaleToFit);
    assert_eq!(area.value.pixel_aspect, Some(1.0));
    assert_eq!((pr.spatial.rotation, pr.spatial.flip), (0, false));

    let shown = pr.for_image(IMAGE, 1, (256, 256)).unwrap();
    assert_eq!((shown.graphics.len(), shown.texts.len()), (1, 1));
    let (layer, line) = &shown.graphics[0];
    assert_eq!(layer.name, "NODULE");
    assert_eq!(line.kind, GraphicKind::Polyline);
    assert_eq!(line.units, Units::Pixel);
    assert_eq!(line.points, [(98.0, 128.0), (158.0, 128.0)]);
    assert!(!line.filled);

    let (_, text) = &shown.texts[0];
    assert_eq!(text.text, "Nodule");
    assert_eq!(
        text.bounding_box,
        Some((Units::Pixel, (100.0, 80.0), (156.0, 95.0)))
    );
    assert_eq!(text.anchor, Some((Units::Pixel, (128.0, 98.0), true)));
    assert_eq!(text.justification, Justification::Center);

    assert!(pr.for_image("1.2.3", 1, (256, 256)).is_none());
}
