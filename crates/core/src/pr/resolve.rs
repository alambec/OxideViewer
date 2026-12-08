//! What a presentation state says about one image.

use std::sync::Arc;

use super::geometry::{display_to_image, displayed_rect};
use super::{
    DisplayedArea, GraphicLayer, GraphicObject, LutShape, Palette, PixelRect, PrOverlay, PrVoi,
    PresentationState, Shutter, Spatial, TextObject, Units,
};
use crate::image::{ModalityLut, VoiWindow};

/// A presentation state resolved for one image; graphics are in `PIXEL` units.
#[derive(Debug, Clone, PartialEq)]
pub struct ImagePresentation {
    pub voi: Option<PrVoi>,
    pub shape: LutShape,
    pub shutter: Shutter,
    pub displayed_area: Option<DisplayedArea>,
    pub spatial: Spatial,
    /// Sorted by layer order.
    pub graphics: Vec<(GraphicLayer, GraphicObject)>,
    /// Sorted by layer order.
    pub texts: Vec<(GraphicLayer, TextObject)>,
    /// Overlays to display: those with an activation layer (PS3.3 C.11.7:
    /// an overlay without one is not displayed), in the state's order.
    pub overlays: Vec<(GraphicLayer, PrOverlay)>,
    /// Overlay of the bitmap shutter, displayed or not.
    pub shutter_overlay: Option<PrOverlay>,
    pub palette: Option<Arc<Palette>>,
}

impl PresentationState {
    /// Whether the state references `frame` (1-based) of instance `sop_uid`.
    pub fn applies_to(&self, sop_uid: &str, frame: u32) -> bool {
        self.references.iter().any(|r| r.matches(sop_uid, frame))
    }

    /// The state as it applies to one image (`image_size` = columns, rows);
    /// `None` if the state does not reference it.
    pub fn for_image(
        &self,
        sop_uid: &str,
        frame: u32,
        image_size: (u32, u32),
    ) -> Option<ImagePresentation> {
        if !self.applies_to(sop_uid, frame) {
            return None;
        }
        let voi = self
            .voi
            .iter()
            .find(|v| v.applies_to(sop_uid, frame))
            .map(|v| v.value);
        let displayed_area = self
            .displayed_areas
            .iter()
            .find(|a| a.applies_to(sop_uid, frame))
            .map(|a| a.value);
        let rect = displayed_area
            .as_ref()
            .map(displayed_rect)
            .unwrap_or(PixelRect {
                left: 0.0,
                top: 0.0,
                right: f64::from(image_size.0),
                bottom: f64::from(image_size.1),
            });
        let spatial = self.spatial;
        let to_pixel = |units: Units, p: (f64, f64)| match units {
            Units::Pixel => p,
            Units::Display => display_to_image(p, rect, spatial),
        };

        let layer_of = |name: &str| {
            self.layers
                .iter()
                .find(|l| l.name == name)
                .cloned()
                .unwrap_or_else(|| unknown_layer(name))
        };

        let mut graphics = Vec::new();
        let mut texts = Vec::new();
        for annotation in self
            .annotations
            .iter()
            .filter(|a| a.applies_to(sop_uid, frame))
        {
            let layer = layer_of(&annotation.value.layer);
            for g in &annotation.value.graphics {
                let mut g = g.clone();
                g.points = g.points.iter().map(|&p| to_pixel(g.units, p)).collect();
                g.units = Units::Pixel;
                graphics.push((layer.clone(), g));
            }
            for t in &annotation.value.texts {
                let mut t = t.clone();
                t.bounding_box = t.bounding_box.map(|(u, a, b)| {
                    let (a, b) = (to_pixel(u, a), to_pixel(u, b));
                    (
                        Units::Pixel,
                        (a.0.min(b.0), a.1.min(b.1)),
                        (a.0.max(b.0), a.1.max(b.1)),
                    )
                });
                t.anchor = t
                    .anchor
                    .map(|(u, p, visible)| (Units::Pixel, to_pixel(u, p), visible));
                texts.push((layer.clone(), t));
            }
        }
        graphics.sort_by_key(|(l, _)| l.order);
        texts.sort_by_key(|(l, _)| l.order);

        let overlays = self
            .overlays
            .iter()
            .filter_map(|o| Some((layer_of(o.layer.as_deref()?), o.clone())))
            .collect();
        let shutter_overlay = self
            .shutter
            .bitmap_group
            .and_then(|group| self.overlays.iter().find(|o| o.group == group).cloned());

        Some(ImagePresentation {
            voi,
            shape: self.presentation_lut,
            shutter: self.shutter.clone(),
            displayed_area,
            spatial,
            graphics,
            texts,
            overlays,
            shutter_overlay,
            palette: self.palette.clone(),
        })
    }
}

/// A layer the state uses without defining it: drawn last, with no colour.
fn unknown_layer(name: &str) -> GraphicLayer {
    GraphicLayer {
        name: name.to_string(),
        order: i32::MAX,
        description: String::new(),
        colour: None,
    }
}

impl PresentationState {
    /// Names of the graphic layers of the state, for the user to show or
    /// hide: the defined layers (by order, then as listed), then the layers
    /// that annotations or overlays use without defining them (as met).
    pub fn layer_names(&self) -> Vec<String> {
        let mut defined: Vec<&GraphicLayer> = self.layers.iter().collect();
        defined.sort_by_key(|l| l.order);
        let mut names: Vec<String> = Vec::new();
        let used = self
            .annotations
            .iter()
            .map(|a| a.value.layer.as_str())
            .chain(self.overlays.iter().filter_map(|o| o.layer.as_deref()));
        for name in defined.iter().map(|l| l.name.as_str()).chain(used) {
            if !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
        }
        names
    }
}

/// Whether the image is displayed inverted. Under a presentation state
/// (`shape` given), only its Presentation LUT Shape inverts: it replaces the
/// effect of `MONOCHROME1` (PS3.4 N.2), so a `MONOCHROME1` image under
/// `INVERSE` is inverted once, never twice. Without one, `MONOCHROME1`
/// inverts. The user's inversion applies on top in both cases.
pub fn display_inverted(shape: Option<LutShape>, monochrome1: bool, user_invert: bool) -> bool {
    let inverted = shape.map_or(monochrome1, |s| s == LutShape::Inverse);
    inverted ^ user_invert
}

/// A window given on the state's modality values, expressed on the image's own
/// values. `pr_lut` is the state's Modality LUT (rescale), `image_lut` the
/// image's. Without `pr_lut`, the window is unchanged; `None` when the
/// relation between the two is not increasing (or not finite): the caller
/// then applies the window as given and tells the user
/// ([`super::Notice::WindowNotRescaled`]).
pub fn voi_on_image_values(
    voi: VoiWindow,
    pr_lut: Option<ModalityLut>,
    image_lut: ModalityLut,
) -> Option<VoiWindow> {
    let Some(pr) = pr_lut else { return Some(voi) };
    if image_lut.slope == 0.0 {
        return None;
    }
    // v_pr = a * v_image + b
    let a = pr.slope / image_lut.slope;
    let b = pr.intercept - a * image_lut.intercept;
    if a <= 0.0 || !a.is_finite() || !b.is_finite() {
        return None;
    }
    Some(VoiWindow {
        center: (voi.center - b) / a,
        width: voi.width / a,
        function: voi.function,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::VoiFunction;
    use crate::pr::{
        GraphicAnnotation, GraphicKind, ImageSelector, Justification, PrKind, Scoped, SizeMode,
    };

    fn sel(sop: &str, frames: &[u32]) -> ImageSelector {
        ImageSelector {
            series_uid: "s".into(),
            sop_uid: sop.into(),
            frames: frames.to_vec(),
        }
    }

    fn win(c: f64, w: f64) -> VoiWindow {
        VoiWindow {
            center: c,
            width: w,
            function: VoiFunction::Linear,
        }
    }

    fn layer(name: &str, order: i32) -> GraphicLayer {
        GraphicLayer {
            name: name.into(),
            order,
            description: String::new(),
            colour: Some([1, 2, 3]),
        }
    }

    fn line(units: Units, points: Vec<(f64, f64)>) -> GraphicObject {
        GraphicObject {
            units,
            kind: GraphicKind::Polyline,
            points,
            filled: false,
            line: None,
            fill: None,
        }
    }

    fn text(s: &str) -> TextObject {
        TextObject {
            text: s.into(),
            bounding_box: None,
            justification: Justification::Left,
            anchor: Some((Units::Pixel, (5.0, 6.0), true)),
            colour: None,
        }
    }

    fn base(references: Vec<ImageSelector>) -> PresentationState {
        PresentationState {
            sop_instance_uid: "pr".into(),
            sop_class_uid: crate::pr::GSPS_SOP_CLASS.into(),
            series_uid: "ps".into(),
            kind: PrKind::Grayscale,
            label: String::new(),
            description: String::new(),
            creation_date: String::new(),
            creation_time: String::new(),
            creator: String::new(),
            instance_number: None,
            references,
            modality_lut: None,
            voi: Vec::new(),
            presentation_lut: LutShape::Identity,
            shutter: Shutter::default(),
            displayed_areas: Vec::new(),
            spatial: Spatial::default(),
            layers: Vec::new(),
            annotations: Vec::new(),
            overlays: Vec::new(),
            palette: None,
            notices: Vec::new(),
        }
    }

    #[test]
    fn unreferenced_image_gets_nothing() {
        let pr = base(vec![sel("A", &[])]);
        assert!(pr.for_image("B", 1, (10, 10)).is_none());
        assert!(!pr.applies_to("B", 1));
        assert!(pr.applies_to("A", 7));
        assert!(pr.for_image("A", 1, (10, 10)).is_some());
    }

    #[test]
    fn scope_is_per_frame() {
        let pr = base(vec![sel("M", &[2])]);
        assert!(pr.for_image("M", 2, (10, 10)).is_some());
        assert!(pr.for_image("M", 1, (10, 10)).is_none());
    }

    #[test]
    fn scoped_window_follows_the_image() {
        let mut pr = base(vec![sel("A", &[]), sel("B", &[])]);
        pr.voi = vec![
            Scoped {
                images: vec![sel("A", &[])],
                value: PrVoi::Window(win(-600.0, 1500.0)),
            },
            Scoped {
                images: vec![sel("B", &[])],
                value: PrVoi::Window(win(40.0, 400.0)),
            },
        ];
        assert_eq!(
            pr.for_image("A", 1, (1, 1)).unwrap().voi,
            Some(PrVoi::Window(win(-600.0, 1500.0)))
        );
        assert_eq!(
            pr.for_image("B", 1, (1, 1)).unwrap().voi,
            Some(PrVoi::Window(win(40.0, 400.0)))
        );
    }

    #[test]
    fn annotations_are_kept_for_their_own_image_only() {
        let mut pr = base(vec![sel("A", &[]), sel("B", &[])]);
        pr.layers = vec![layer("L", 1)];
        pr.annotations = vec![Scoped {
            images: vec![sel("A", &[])],
            value: GraphicAnnotation {
                layer: "L".into(),
                graphics: vec![line(Units::Pixel, vec![(1.0, 2.0), (3.0, 4.0)])],
                texts: vec![text("hi")],
            },
        }];
        let a = pr.for_image("A", 1, (10, 10)).unwrap();
        assert_eq!((a.graphics.len(), a.texts.len()), (1, 1));
        let b = pr.for_image("B", 1, (10, 10)).unwrap();
        assert!(b.graphics.is_empty() && b.texts.is_empty());
    }

    #[test]
    fn graphics_are_sorted_by_layer_order() {
        let mut pr = base(vec![sel("A", &[])]);
        pr.layers = vec![layer("TOP", 5), layer("BOTTOM", 1)];
        let ann = |layer: &str, x: f64| Scoped {
            images: vec![],
            value: GraphicAnnotation {
                layer: layer.into(),
                graphics: vec![line(Units::Pixel, vec![(x, 0.0)])],
                texts: vec![],
            },
        };
        pr.annotations = vec![ann("TOP", 1.0), ann("GHOST", 2.0), ann("BOTTOM", 3.0)];
        let g = pr.for_image("A", 1, (10, 10)).unwrap().graphics;
        let names: Vec<_> = g.iter().map(|(l, _)| l.name.as_str()).collect();
        assert_eq!(names, ["BOTTOM", "TOP", "GHOST"]);
        assert_eq!(g[2].0.order, i32::MAX);
        assert_eq!(g[2].0.colour, None);
    }

    #[test]
    fn display_units_become_pixels_of_the_displayed_area() {
        let mut pr = base(vec![sel("A", &[])]);
        pr.displayed_areas = vec![Scoped {
            images: vec![],
            value: DisplayedArea {
                top_left: (11, 21),
                bottom_right: (30, 60),
                size_mode: SizeMode::ScaleToFit,
                pixel_aspect: None,
            },
        }];
        let mut t = text("t");
        t.bounding_box = Some((Units::Display, (0.0, 0.0), (1.0, 1.0)));
        pr.annotations = vec![Scoped {
            images: vec![],
            value: GraphicAnnotation {
                layer: "L".into(),
                graphics: vec![line(Units::Display, vec![(0.5, 0.5)])],
                texts: vec![t],
            },
        }];
        let p = pr.for_image("A", 1, (100, 100)).unwrap();
        assert_eq!(p.graphics[0].1.points, vec![(20.0, 40.0)]);
        assert_eq!(p.graphics[0].1.units, Units::Pixel);
        assert_eq!(
            p.texts[0].1.bounding_box,
            Some((Units::Pixel, (10.0, 20.0), (30.0, 60.0)))
        );
        // Without a displayed area, the whole image is used.
        pr.displayed_areas.clear();
        let p = pr.for_image("A", 1, (100, 50)).unwrap();
        assert_eq!(p.graphics[0].1.points, vec![(50.0, 25.0)]);
    }

    #[test]
    fn pr_modality_lut_is_brought_back_to_image_values() {
        let w = voi_on_image_values(
            win(40.0, 400.0),
            Some(ModalityLut {
                slope: 2.0,
                intercept: -2048.0,
            }),
            ModalityLut {
                slope: 1.0,
                intercept: -1024.0,
            },
        );
        let w = w.unwrap();
        assert_eq!((w.center, w.width), (20.0, 200.0));
        let same = voi_on_image_values(win(40.0, 400.0), None, ModalityLut::default());
        assert_eq!(same, Some(win(40.0, 400.0)));
        let neg = voi_on_image_values(
            win(40.0, 400.0),
            Some(ModalityLut {
                slope: -1.0,
                intercept: 0.0,
            }),
            ModalityLut::default(),
        );
        assert_eq!(neg, None, "a decreasing relation cannot be applied");
        let flat = voi_on_image_values(
            win(40.0, 400.0),
            Some(ModalityLut::default()),
            ModalityLut {
                slope: 0.0,
                intercept: 0.0,
            },
        );
        assert_eq!(flat, None);
    }

    fn overlay(group: u16, layer: Option<&str>) -> PrOverlay {
        PrOverlay {
            group,
            rows: 2,
            cols: 2,
            origin: (1, 1),
            bits: vec![1, 0, 0, 1].into(),
            layer: layer.map(Into::into),
            label: String::new(),
        }
    }

    #[test]
    fn overlays_without_activation_layer_are_not_displayed() {
        let mut pr = base(vec![sel("A", &[])]);
        pr.layers = vec![layer("L", 1)];
        pr.overlays = vec![overlay(0x6000, None), overlay(0x6002, Some("L"))];
        pr.shutter.bitmap_group = Some(0x6000);
        let p = pr.for_image("A", 1, (3, 3)).unwrap();
        let groups: Vec<u16> = p.overlays.iter().map(|(_, o)| o.group).collect();
        assert_eq!(groups, [0x6002]);
        assert_eq!(p.overlays[0].0.name, "L");
        // The bitmap shutter still finds its overlay, which is not displayed.
        assert_eq!(p.shutter_overlay.as_ref().map(|o| o.group), Some(0x6000));
        let mask = crate::pr::shutter_mask(&p.shutter, p.shutter_overlay.as_slice(), 3, 3).unwrap();
        assert_eq!(mask, vec![1, 0, 0, 0, 1, 0, 0, 0, 0]);
        // Without a bitmap shutter, no shutter overlay.
        pr.shutter.bitmap_group = None;
        assert!(
            pr.for_image("A", 1, (3, 3))
                .unwrap()
                .shutter_overlay
                .is_none()
        );
    }

    #[test]
    fn overlay_bits_and_palette_are_shared_not_copied() {
        let mut pr = base(vec![sel("A", &[])]);
        pr.overlays = vec![overlay(0x6000, Some("L"))];
        pr.palette = Some(Arc::new(Palette {
            red: vec![0; 4],
            green: vec![0; 4],
            blue: vec![0; 4],
            bits: 8,
        }));
        let p = pr.for_image("A", 1, (3, 3)).unwrap();
        assert!(Arc::ptr_eq(&p.overlays[0].1.bits, &pr.overlays[0].bits));
        assert!(Arc::ptr_eq(
            p.palette.as_ref().unwrap(),
            pr.palette.as_ref().unwrap()
        ));
    }

    #[test]
    fn monochrome1_is_inverted_once_under_inverse() {
        use LutShape::{Identity, Inverse};
        // (shape, MONOCHROME1, user invert) -> inverted
        let cases = [
            // No state: MONOCHROME1 inverts, MONOCHROME2 does not.
            (None, false, false, false),
            (None, true, false, true),
            (None, false, true, true),
            (None, true, true, false),
            // IDENTITY replaces the effect of MONOCHROME1.
            (Some(Identity), false, false, false),
            (Some(Identity), true, false, false),
            (Some(Identity), false, true, true),
            (Some(Identity), true, true, true),
            // INVERSE: inverted once, whatever the photometry.
            (Some(Inverse), false, false, true),
            (Some(Inverse), true, false, true),
            (Some(Inverse), false, true, false),
            (Some(Inverse), true, true, false),
        ];
        for (shape, mono1, user, expected) in cases {
            assert_eq!(
                display_inverted(shape, mono1, user),
                expected,
                "{shape:?} MONOCHROME1={mono1} user={user}"
            );
        }
    }

    #[test]
    fn layer_names_include_layers_used_but_not_defined() {
        let mut pr = base(vec![sel("A", &[])]);
        pr.layers = vec![layer("TOP", 5), layer("BOTTOM", 1)];
        let ann = |layer: &str| Scoped {
            images: vec![],
            value: GraphicAnnotation {
                layer: layer.into(),
                graphics: vec![],
                texts: vec![],
            },
        };
        pr.annotations = vec![ann("TOP"), ann("GHOST"), ann("GHOST")];
        pr.overlays = vec![overlay(0x6000, Some("SHADOW")), overlay(0x6002, None)];
        assert_eq!(pr.layer_names(), ["BOTTOM", "TOP", "GHOST", "SHADOW"]);
    }
}
