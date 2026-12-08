//! Graphic layers, graphic annotations and overlay planes of a presentation state.

use dicom_core::Tag;
use dicom_dictionary_std::tags;
use dicom_object::InMemDicomObject;

use super::decode::{floats, ints, items, scope, text};
use super::{
    FillStyle, GraphicAnnotation, GraphicKind, GraphicLayer, GraphicObject, Justification,
    LineStyle, Notice, PrOverlay, PresentationState, Scoped, TextObject, Units,
};
use crate::seg::color::dicom_lab_to_srgb;
use crate::study::MAX_FRAME_PIXELS;

fn upper(obj: &InMemDicomObject, tag: Tag) -> String {
    text(obj, tag)
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase()
}

fn lab(obj: &InMemDicomObject, tag: Tag) -> Option<[u8; 3]> {
    match ints(obj, tag).as_slice() {
        &[l, a, b] => {
            let c = |v: i64| u16::try_from(v).ok();
            Some(dicom_lab_to_srgb([c(l)?, c(a)?, c(b)?]))
        }
        _ => None,
    }
}

fn layer(item: &InMemDicomObject) -> GraphicLayer {
    let colour = lab(item, tags::GRAPHIC_LAYER_RECOMMENDED_DISPLAY_CIE_LAB_VALUE).or_else(|| {
        let g = *ints(
            item,
            tags::GRAPHIC_LAYER_RECOMMENDED_DISPLAY_GRAYSCALE_VALUE,
        )
        .first()?;
        let g = (u16::try_from(g).ok()? as f64 / 65535.0 * 255.0).round() as u8;
        Some([g; 3])
    });
    GraphicLayer {
        name: text(item, tags::GRAPHIC_LAYER).unwrap_or_default(),
        order: ints(item, tags::GRAPHIC_LAYER_ORDER)
            .first()
            .and_then(|&o| i32::try_from(o).ok())
            .unwrap_or(0),
        description: text(item, tags::GRAPHIC_LAYER_DESCRIPTION).unwrap_or_default(),
        colour,
    }
}

fn units(value: &str) -> Option<Units> {
    match value {
        "PIXEL" => Some(Units::Pixel),
        "DISPLAY" => Some(Units::Display),
        _ => None,
    }
}

fn pair(obj: &InMemDicomObject, tag: Tag) -> Option<(f64, f64)> {
    match floats(obj, tag).as_slice() {
        &[x, y] => Some((x, y)),
        _ => None,
    }
}

fn graphic(
    item: &InMemDicomObject,
    notices: &mut Vec<Notice>,
    matrix: &mut usize,
) -> Option<GraphicObject> {
    let malformed = |notices: &mut Vec<Notice>| {
        notices.push(Notice::Malformed("GraphicObjectSequence".into()));
        None
    };
    let unit = upper(item, tags::GRAPHIC_ANNOTATION_UNITS);
    if unit == "MATRIX" {
        *matrix += 1;
        return None;
    }
    let Some(units) = units(&unit) else {
        return malformed(notices);
    };
    let (kind, needed) = match upper(item, tags::GRAPHIC_TYPE).as_str() {
        "POINT" => (GraphicKind::Point, 1),
        "POLYLINE" => (GraphicKind::Polyline, 2),
        "INTERPOLATED" => (GraphicKind::Interpolated, 2),
        "CIRCLE" => (GraphicKind::Circle, 2),
        "ELLIPSE" => (GraphicKind::Ellipse, 4),
        _ => return malformed(notices),
    };
    let data = floats(item, tags::GRAPHIC_DATA);
    let declared = ints(item, tags::NUMBER_OF_GRAPHIC_POINTS).first().copied();
    let count = data.len() / 2;
    let exact = matches!(
        kind,
        GraphicKind::Point | GraphicKind::Circle | GraphicKind::Ellipse
    );
    if !data.len().is_multiple_of(2)
        || declared != Some(count as i64)
        || count < needed
        || (exact && count != needed)
    {
        return malformed(notices);
    }
    let points = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| (p[0], p[1]))
        .collect();

    let line = items(item, tags::LINE_STYLE_SEQUENCE)
        .first()
        .map(|s| LineStyle {
            colour: lab(s, tags::PATTERN_ON_COLOR_CIE_LAB_VALUE),
            thickness: floats(s, tags::LINE_THICKNESS).first().copied(),
            dashed: upper(s, tags::LINE_DASHING_STYLE) == "DASHED",
        });
    let fill = items(item, tags::FILL_STYLE_SEQUENCE)
        .first()
        .map(|s| FillStyle {
            colour: lab(s, tags::PATTERN_ON_COLOR_CIE_LAB_VALUE),
            opacity: floats(s, tags::PATTERN_ON_OPACITY).first().copied(),
        });
    Some(GraphicObject {
        units,
        kind,
        points,
        filled: upper(item, tags::GRAPHIC_FILLED) == "Y",
        line,
        fill,
    })
}

fn text_object(item: &InMemDicomObject, notices: &mut Vec<Notice>) -> Option<TextObject> {
    let bounding_box = match (
        units(&upper(item, tags::BOUNDING_BOX_ANNOTATION_UNITS)),
        pair(item, tags::BOUNDING_BOX_TOP_LEFT_HAND_CORNER),
        pair(item, tags::BOUNDING_BOX_BOTTOM_RIGHT_HAND_CORNER),
    ) {
        (Some(u), Some(a), Some(b)) => Some((u, a, b)),
        _ => None,
    };
    let anchor = match (
        units(&upper(item, tags::ANCHOR_POINT_ANNOTATION_UNITS)),
        pair(item, tags::ANCHOR_POINT),
    ) {
        (Some(u), Some(p)) => Some((u, p, upper(item, tags::ANCHOR_POINT_VISIBILITY) == "Y")),
        _ => None,
    };
    if bounding_box.is_none() && anchor.is_none() {
        notices.push(Notice::Malformed("TextObjectSequence".into()));
        return None;
    }
    let justification = match upper(item, tags::BOUNDING_BOX_TEXT_HORIZONTAL_JUSTIFICATION).as_str()
    {
        "RIGHT" => Justification::Right,
        "CENTER" => Justification::Center,
        _ => Justification::Left,
    };
    Some(TextObject {
        text: text(item, tags::UNFORMATTED_TEXT_VALUE).unwrap_or_default(),
        bounding_box,
        justification,
        anchor,
        colour: items(item, tags::TEXT_STYLE_SEQUENCE)
            .first()
            .and_then(|s| lab(s, tags::TEXT_COLOR_CIE_LAB_VALUE)),
    })
}

fn overlay(obj: &InMemDicomObject, group: u16, notices: &mut Vec<Notice>) -> Option<PrOverlay> {
    let tag = |element| Tag(group, element);
    let data = obj.element(tag(0x3000)).ok()?.to_bytes().ok()?;
    let dim = |element| {
        ints(obj, tag(element))
            .first()
            .and_then(|&v| u16::try_from(v).ok())
            .filter(|&v| v > 0)
    };
    let bits_allocated = ints(obj, tag(0x0100)).first().copied().unwrap_or(1);
    let (Some(rows), Some(cols)) = (dim(0x0010), dim(0x0011)) else {
        notices.push(Notice::Malformed("OverlayRows".into()));
        return None;
    };
    // Expanded to one byte per bit below: an overlay larger than any
    // displayable frame (or whose size overflows 32 bits) is not allocated.
    let Some(count) = usize::from(rows)
        .checked_mul(usize::from(cols))
        .filter(|&count| count <= MAX_FRAME_PIXELS)
    else {
        notices.push(Notice::Malformed("OverlayRows".into()));
        return None;
    };
    if bits_allocated != 1 || data.len() < count.div_ceil(8) {
        notices.push(Notice::Malformed("OverlayData".into()));
        return None;
    }
    let bits = (0..count).map(|i| (data[i / 8] >> (i % 8)) & 1).collect();
    let origin = match ints(obj, tag(0x0050)).as_slice() {
        &[row, col] => (row as i32, col as i32),
        _ => (1, 1),
    };
    Some(PrOverlay {
        group,
        rows,
        cols,
        origin,
        bits,
        layer: text(obj, tag(0x1001)).filter(|l| !l.is_empty()),
        label: text(obj, tag(0x1500)).unwrap_or_default(),
    })
}

/// Fills layers, annotations, overlays and their notices of `pr` from `obj`.
pub(super) fn read(obj: &InMemDicomObject, pr: &mut PresentationState) {
    pr.layers = items(obj, tags::GRAPHIC_LAYER_SEQUENCE)
        .iter()
        .map(layer)
        .collect();
    pr.layers.sort_by_key(|l| l.order);

    let (mut compound, mut matrix) = (0, 0);
    for item in items(obj, tags::GRAPHIC_ANNOTATION_SEQUENCE) {
        compound += items(item, tags::COMPOUND_GRAPHIC_SEQUENCE).len();
        let graphics = items(item, tags::GRAPHIC_OBJECT_SEQUENCE)
            .iter()
            .filter_map(|g| graphic(g, &mut pr.notices, &mut matrix))
            .collect();
        let texts = items(item, tags::TEXT_OBJECT_SEQUENCE)
            .iter()
            .filter_map(|t| text_object(t, &mut pr.notices))
            .collect();
        pr.annotations.push(Scoped {
            images: scope(item, &pr.references),
            value: GraphicAnnotation {
                layer: text(item, tags::GRAPHIC_LAYER).unwrap_or_default(),
                graphics,
                texts,
            },
        });
    }
    if compound > 0 {
        pr.notices.push(Notice::CompoundGraphics(compound));
    }
    if matrix > 0 {
        pr.notices.push(Notice::MatrixUnits(matrix));
    }

    let mut image_overlays = Vec::new();
    for group in (0x6000u16..=0x601E).step_by(2) {
        if obj.element(Tag(group, 0x3000)).is_ok() {
            pr.overlays.extend(overlay(obj, group, &mut pr.notices));
        } else if obj.element(Tag(group, 0x1001)).is_ok() {
            image_overlays.push(group);
        }
    }
    if !image_overlays.is_empty() {
        pr.notices.push(Notice::ImageOverlays(image_overlays));
    }
}
