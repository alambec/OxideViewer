//! Shutter masks and overlay label layers of a presentation state.

use super::{GraphicLayer, PrOverlay, Shutter, ShutterColor};
use crate::seg::color::dicom_lab_to_srgb;
use crate::seg::paint::polygon_pixels;

/// Mask of the shuttered pixels (1 = hidden), `cols × rows` row by row;
/// `None` without any shutter. Shapes combine by intersection of the visible
/// parts, each tested on pixel centres: the rectangle keeps the pixels
/// between its edges, both included; the circle those within its radius,
/// edge included; the polygon follows the even-odd rule of
/// [`polygon_pixels`] (shared with the contour tool), with half-open edges: a
/// centre on a left or top edge is inside, on a right or bottom edge
/// outside (a polygon through the centres of pixels 1 and 4 shows pixels 1
/// to 3). A bitmap shutter hides the pixels set in the overlay of its group
/// (`overlays` is searched for it); pixels outside that overlay stay visible.
pub fn shutter_mask(
    shutter: &Shutter,
    overlays: &[PrOverlay],
    cols: u32,
    rows: u32,
) -> Option<Vec<u8>> {
    if shutter.is_empty() {
        return None;
    }
    let (w, h) = (cols as usize, rows as usize);
    let mut mask = vec![0u8; w * h];
    let centres = |f: &mut dyn FnMut(usize, usize, f64, f64) -> bool, mask: &mut Vec<u8>| {
        for r in 0..h {
            for c in 0..w {
                if !f(c, r, c as f64 + 0.5, r as f64 + 0.5) {
                    mask[r * w + c] = 1;
                }
            }
        }
    };
    if let Some(rect) = shutter.rectangle {
        centres(
            &mut |_, _, x, y| {
                x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom
            },
            &mut mask,
        );
    }
    if let Some(((cx, cy), radius)) = shutter.circle {
        centres(
            &mut |_, _, x, y| (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius,
            &mut mask,
        );
    }
    if let Some(polygon) = &shutter.polygon {
        let mut inside = vec![false; w * h];
        for (c, r) in polygon_pixels(polygon, w, h) {
            inside[r * w + c] = true;
        }
        centres(&mut |c, r, _, _| inside[r * w + c], &mut mask);
    }
    if let Some(group) = shutter.bitmap_group
        && let Some(overlay) = overlays.iter().find(|o| o.group == group)
    {
        place(overlay, w, h, |idx| mask[idx] = 1);
    }
    Some(mask)
}

/// Calls `set` with the index (in a `w × h` image) of every set overlay pixel
/// that falls inside the image.
fn place(overlay: &PrOverlay, w: usize, h: usize, mut set: impl FnMut(usize)) {
    let (oc, or) = (i64::from(overlay.cols), i64::from(overlay.rows));
    for r in 0..or {
        for c in 0..oc {
            if overlay
                .bits
                .get((r * oc + c) as usize)
                .copied()
                .unwrap_or(0)
                == 0
            {
                continue;
            }
            let row = i64::from(overlay.origin.0) - 1 + r;
            let col = i64::from(overlay.origin.1) - 1 + c;
            if (0..h as i64).contains(&row) && (0..w as i64).contains(&col) {
                set(row as usize * w + col as usize);
            }
        }
    }
}

/// sRGB of a shutter presentation value.
pub fn shutter_rgb(color: ShutterColor) -> [u8; 3] {
    match color {
        ShutterColor::Grey(p) => {
            let g = (f64::from(p) / 65535.0 * 255.0).round() as u8;
            [g, g, g]
        }
        ShutterColor::Lab(lab) => dicom_lab_to_srgb(lab),
    }
}

/// Label image (overlay rank + 1, 0 = none; later overlays win) and RGBA
/// look-up table of 256 entries (0 transparent, the colour of the overlay's
/// activation layer, white if it has none). `None` without overlays. Only the
/// first 255 overlays are drawn; the others are dropped.
pub fn overlay_labels(
    overlays: &[(GraphicLayer, PrOverlay)],
    cols: u32,
    rows: u32,
) -> Option<(Vec<u8>, Vec<u8>)> {
    if overlays.is_empty() {
        return None;
    }
    let (w, h) = (cols as usize, rows as usize);
    let mut labels = vec![0u8; w * h];
    let mut lut = vec![0u8; 256 * 4];
    for (rank, (layer, overlay)) in overlays.iter().take(255).enumerate() {
        let label = rank as u8 + 1;
        let rgb = layer.colour.unwrap_or([255; 3]);
        lut[label as usize * 4..label as usize * 4 + 4]
            .copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        place(overlay, w, h, |idx| labels[idx] = label);
    }
    Some((labels, lut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pr::PixelRect;
    use crate::seg::color::srgb_to_dicom_lab;

    fn visible(mask: &[u8], cols: usize, c: usize, r: usize) -> bool {
        mask[r * cols + c] == 0
    }

    fn overlay(group: u16, rows: u16, cols: u16, origin: (i32, i32), bits: Vec<u8>) -> PrOverlay {
        PrOverlay {
            group,
            rows,
            cols,
            origin,
            bits: bits.into(),
            layer: None,
            label: String::new(),
        }
    }

    #[test]
    fn rectangle_shutter_uses_inclusive_pixel_edges() {
        let s = Shutter {
            rectangle: Some(PixelRect {
                left: 1.0,
                top: 1.0,
                right: 3.0,
                bottom: 3.0,
            }),
            ..Default::default()
        };
        let m = shutter_mask(&s, &[], 4, 4).unwrap();
        for r in 0..4 {
            for c in 0..4 {
                assert_eq!(
                    visible(&m, 4, c, r),
                    (1..=2).contains(&c) && (1..=2).contains(&r),
                    "{c},{r}"
                );
            }
        }
    }

    #[test]
    fn circular_shutter_tests_pixel_centres() {
        let s = Shutter {
            circle: Some(((2.0, 2.0), 1.0)),
            ..Default::default()
        };
        let m = shutter_mask(&s, &[], 4, 4).unwrap();
        let vis: Vec<_> = (0..16)
            .filter(|i| m[*i] == 0)
            .map(|i| (i % 4, i / 4))
            .collect();
        assert_eq!(vis, vec![(1, 1), (2, 1), (1, 2), (2, 2)]);
    }

    #[test]
    fn shutters_combine_by_intersection() {
        let s = Shutter {
            rectangle: Some(PixelRect {
                left: 0.0,
                top: 0.0,
                right: 2.0,
                bottom: 4.0,
            }),
            polygon: Some(vec![(1.0, 0.0), (4.0, 0.0), (4.0, 4.0), (1.0, 4.0)]),
            ..Default::default()
        };
        let m = shutter_mask(&s, &[], 4, 4).unwrap();
        let cols_visible: Vec<usize> = (0..4).filter(|c| visible(&m, 4, *c, 0)).collect();
        assert_eq!(cols_visible, vec![1]);
        assert!(shutter_mask(&Shutter::default(), &[], 4, 4).is_none());
    }

    #[test]
    fn polygon_shutter_boundary_is_half_open_on_pixel_centres() {
        // Vertices on the centres of pixels (1,1) and (4,4), 1-based, as
        // decoded: (column − 0.5, row − 0.5).
        let s = Shutter {
            polygon: Some(vec![(0.5, 0.5), (3.5, 0.5), (3.5, 3.5), (0.5, 3.5)]),
            ..Default::default()
        };
        let m = shutter_mask(&s, &[], 5, 5).unwrap();
        for r in 0..5 {
            for c in 0..5 {
                // Centres on the left and top edges are inside, on the right
                // and bottom edges outside: 0-based pixels 0..=2.
                assert_eq!(visible(&m, 5, c, r), c <= 2 && r <= 2, "{c},{r}");
            }
        }
        // Even-odd: a self-crossing polygon leaves its doubly covered part out.
        let star = Shutter {
            polygon: Some(vec![
                (0.0, 0.0),
                (4.0, 0.0),
                (4.0, 4.0),
                (2.0, 4.0),
                (2.0, 2.0),
                (6.0, 2.0),
                (6.0, 6.0),
                (0.0, 6.0),
            ]),
            ..Default::default()
        };
        let m = shutter_mask(&star, &[], 6, 6).unwrap();
        assert!(!visible(&m, 6, 3, 3), "covered twice: outside");
        assert!(visible(&m, 6, 0, 0) && visible(&m, 6, 5, 5));
    }

    #[test]
    fn bitmap_shutter_reads_its_overlay() {
        let o = overlay(0x6000, 2, 2, (1, 1), vec![1, 0, 0, 1]);
        let s = Shutter {
            bitmap_group: Some(0x6000),
            ..Default::default()
        };
        let m = shutter_mask(&s, &[o], 3, 3).unwrap();
        assert_eq!(m, vec![1, 0, 0, 0, 1, 0, 0, 0, 0]);
    }

    #[test]
    fn grey_and_lab_shutter_colours() {
        assert_eq!(shutter_rgb(ShutterColor::Grey(0)), [0, 0, 0]);
        assert_eq!(shutter_rgb(ShutterColor::Grey(65535)), [255, 255, 255]);
        let blue = shutter_rgb(ShutterColor::Lab(srgb_to_dicom_lab([0, 0, 255])));
        assert!(blue[2] > 240 && blue[0] < 15 && blue[1] < 15, "{blue:?}");
    }

    #[test]
    fn overlay_is_placed_at_its_origin_and_clipped() {
        let o = overlay(0x6000, 16, 16, (250, 250), vec![1; 256]);
        let layer = GraphicLayer {
            name: "L".into(),
            order: 0,
            description: String::new(),
            colour: Some([1, 2, 3]),
        };
        let (labels, lut) = overlay_labels(&[(layer, o)], 256, 256).unwrap();
        assert_eq!(labels.iter().filter(|l| **l == 1).count(), 49);
        assert_eq!(labels[249 * 256 + 249], 1);
        assert_eq!(labels[248 * 256 + 249], 0);
        assert_eq!(&lut[4..8], &[1, 2, 3, 255]);
        assert_eq!(&lut[0..4], &[0, 0, 0, 0]);
        assert!(overlay_labels(&[], 4, 4).is_none());
    }
}
