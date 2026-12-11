//! Viewport grid layouts.

/// A grid of `rows × cols` viewports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub rows: u8,
    pub cols: u8,
}

impl Layout {
    pub const fn new(rows: u8, cols: u8) -> Layout {
        Layout { rows, cols }
    }

    pub fn cells(&self) -> usize {
        usize::from(self.rows) * usize::from(self.cols)
    }

    /// `"2x3"`, used in test ids and labels.
    pub fn label(&self) -> String {
        format!("{}x{}", self.rows, self.cols)
    }
}

/// Layouts offered in the toolbar.
pub const LAYOUT_PRESETS: [Layout; 7] = [
    Layout::new(1, 1),
    Layout::new(1, 2),
    Layout::new(1, 3),
    Layout::new(2, 1),
    Layout::new(2, 2),
    Layout::new(2, 3),
    Layout::new(3, 3),
];

/// Most viewports any preset shows.
pub const MAX_CELLS: usize = 9;

/// Size of the texts at the edges of a viewport (corners, orientation, values under the
/// pointer), in CSS pixels, from the viewport's size in CSS pixels: 12 px up to 400 px on its
/// shorter side (a 3 × 3 grid), then growing with it, 18 px at 1 200 px (one viewport on a
/// large screen), 20 px at most. Written as `--overlay-font` on the viewport by
/// [`set_overlay_font`]; the style sheet sizes everything at the edges from it.
pub fn overlay_font_px(css_width: f64, css_height: f64) -> f64 {
    let side = css_width.min(css_height);
    if !side.is_finite() || side <= 0.0 {
        return OVERLAY_FONT_MIN;
    }
    (OVERLAY_FONT_MIN + (side - 400.0) * 0.0075).clamp(OVERLAY_FONT_MIN, OVERLAY_FONT_MAX)
}

pub const OVERLAY_FONT_MIN: f64 = 12.0;
pub const OVERLAY_FONT_MAX: f64 = 20.0;

/// Writes `--overlay-font` on `node` for a viewport of `device` pixels (its canvas' drawing
/// buffer) at `dpr` device pixels per CSS pixel.
pub fn set_overlay_font(node: &web_sys::HtmlElement, device: (u32, u32), dpr: f64) {
    let dpr = if dpr > 0.0 { dpr } else { 1.0 };
    let px = overlay_font_px(f64::from(device.0) / dpr, f64::from(device.1) / dpr);
    let _ = node
        .style()
        .set_property("--overlay-font", &format!("{px:.1}px"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_texts_grow_with_the_viewport() {
        assert_eq!(overlay_font_px(300.0, 300.0), 12.0);
        assert_eq!(overlay_font_px(1600.0, 400.0), 12.0);
        assert!((overlay_font_px(800.0, 900.0) - 15.0).abs() < 1e-9);
        assert!((overlay_font_px(2000.0, 1200.0) - 18.0).abs() < 1e-9);
        assert_eq!(overlay_font_px(3000.0, 2000.0), 20.0);
        assert_eq!(overlay_font_px(0.0, 0.0), 12.0);
        assert_eq!(overlay_font_px(f64::NAN, 10.0), 12.0);
    }

    #[test]
    fn presets_fit_in_max_cells() {
        assert!(LAYOUT_PRESETS.iter().all(|l| l.cells() <= MAX_CELLS));
        assert_eq!(Layout::new(2, 3).cells(), 6);
        assert_eq!(Layout::new(2, 3).label(), "2x3");
        // One row of three (also the MPR's), and one of two second: what `LAYOUT_PRESETS[1]`
        // gives a report beside an image.
        assert!(LAYOUT_PRESETS.contains(&Layout::new(1, 3)));
        assert_eq!(LAYOUT_PRESETS[1], Layout::new(1, 2));
    }
}
