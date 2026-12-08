//! Measurements on a slide: points in base-level pixels, values in mm when
//! the slide's spacing is believable (`wsi::Pyramid::spacing_mm`), in
//! pixels otherwise — never micrometres computed from a placeholder spacing.

use crate::annotation::{AnnotationKind, Measurement, RoiStats};

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn area_only(area: f64) -> Measurement {
    Measurement::Roi(RoiStats {
        area_mm2: area,
        pixels: 0,
        mean: 0.0,
        std_dev: 0.0,
        min: 0.0,
        max: 0.0,
    })
}

/// Value of a measurement on a slide: lengths in mm (pixels without
/// spacing), angles in degrees, ellipse and rectangle areas in mm² (px²)
/// with no pixel statistics. A probe and an arrow have no value here (the
/// probe reads a colour, see `format_rgb`). Cobb angles, polygons, freehand
/// regions and polylines are not offered on a slide (its regions are zones,
/// `core::zone`): no value.
pub fn measure(
    kind: AnnotationKind,
    points: &[(f64, f64)],
    spacing_mm: Option<f64>,
) -> Measurement {
    let k = spacing_mm.unwrap_or(1.0);
    match (kind, points) {
        (AnnotationKind::Length, [a, b]) => Measurement::Length(distance(*a, *b) * k),
        (AnnotationKind::Angle, [a, v, c]) => {
            let (u, w) = ((a.0 - v.0, a.1 - v.1), (c.0 - v.0, c.1 - v.1));
            let (nu, nw) = (u.0.hypot(u.1), w.0.hypot(w.1));
            if nu == 0.0 || nw == 0.0 {
                return Measurement::None;
            }
            let cos = ((u.0 * w.0 + u.1 * w.1) / (nu * nw)).clamp(-1.0, 1.0);
            Measurement::Angle(cos.acos().to_degrees())
        }
        (AnnotationKind::EllipseRoi, [a, b]) => {
            let (rx, ry) = ((b.0 - a.0).abs() / 2.0, (b.1 - a.1).abs() / 2.0);
            area_only(std::f64::consts::PI * rx * ry * k * k)
        }
        (AnnotationKind::RectangleRoi, [a, b]) => {
            area_only((b.0 - a.0).abs() * (b.1 - a.1).abs() * k * k)
        }
        _ => Measurement::None,
    }
}

/// Text of a slide measurement: below 1 mm in whole µm (`"350 µm"`), above
/// in mm (`"1.25 mm"`), areas in µm² below 0.01 mm², otherwise mm²; without
/// calibration in `px` / `px²`; angles in degrees. Decimal point, as the
/// other measurements of the viewer.
pub fn format(m: &Measurement, calibrated: bool) -> String {
    match m {
        Measurement::Length(l) if calibrated && *l < 1.0 => format!("{:.0} µm", l * 1000.0),
        Measurement::Length(l) if calibrated => format!("{l:.2} mm"),
        Measurement::Length(l) => format!("{l:.0} px"),
        Measurement::Angle(d) => format!("{d:.1}°"),
        Measurement::Roi(s) if calibrated && s.area_mm2 < 0.01 => {
            format!("{:.0} µm²", s.area_mm2 * 1e6)
        }
        Measurement::Roi(s) if calibrated => format!("{:.2} mm²", s.area_mm2),
        Measurement::Roi(s) => format!("{:.0} px²", s.area_mm2),
        Measurement::Probe { .. } | Measurement::None => String::new(),
    }
}

/// Colour read by a probe on a slide.
pub fn format_rgb(rgb: [u8; 3]) -> String {
    format!("R {} V {} B {}", rgb[0], rgb[1], rgb[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPACING: Option<f64> = Some(0.00025);

    #[test]
    fn length_uses_the_spacing() {
        let m = measure(
            AnnotationKind::Length,
            &[(0.0, 0.0), (1400.0, 0.0)],
            SPACING,
        );
        assert_eq!(format(&m, true), "350 µm");
    }

    #[test]
    fn long_lengths_are_in_millimetres() {
        let m = measure(
            AnnotationKind::Length,
            &[(0.0, 0.0), (0.0, 5000.0)],
            SPACING,
        );
        assert_eq!(format(&m, true), "1.25 mm");
    }

    #[test]
    fn measures_without_spacing_are_in_pixels() {
        let m = measure(AnnotationKind::Length, &[(0.0, 0.0), (812.0, 0.0)], None);
        assert_eq!(format(&m, false), "812 px");
        let r = measure(
            AnnotationKind::RectangleRoi,
            &[(10.0, 10.0), (110.0, 62.0)],
            None,
        );
        assert_eq!(format(&r, false), "5200 px²");
    }

    #[test]
    fn ellipse_area_in_square_millimetres() {
        let m = measure(
            AnnotationKind::EllipseRoi,
            &[(0.0, 0.0), (2000.0, 1000.0)],
            SPACING,
        );
        let Measurement::Roi(s) = &m else {
            panic!("{m:?}")
        };
        let expected = std::f64::consts::PI * 0.25 * 0.125;
        assert!((s.area_mm2 - expected).abs() < 1e-9 * expected);
        assert_eq!(format(&m, true), "0.10 mm²");
        let small = measure(
            AnnotationKind::RectangleRoi,
            &[(0.0, 0.0), (200.0, 100.0)],
            SPACING,
        );
        assert_eq!(format(&small, true), "1250 µm²");
    }

    #[test]
    fn angle_in_degrees() {
        let m = measure(
            AnnotationKind::Angle,
            &[(10.0, 0.0), (0.0, 0.0), (0.0, 7.0)],
            SPACING,
        );
        assert_eq!(format(&m, true), "90.0°");
        let flat = measure(
            AnnotationKind::Angle,
            &[(0.0, 0.0), (0.0, 0.0), (1.0, 0.0)],
            None,
        );
        assert_eq!(flat, Measurement::None);
    }

    #[test]
    fn probe_and_arrow_have_no_value() {
        assert_eq!(
            measure(AnnotationKind::Probe, &[(1.0, 1.0)], SPACING),
            Measurement::None
        );
        assert_eq!(
            measure(AnnotationKind::Arrow, &[(1.0, 1.0), (2.0, 2.0)], SPACING),
            Measurement::None
        );
        assert_eq!(format(&Measurement::None, true), "");
    }

    #[test]
    fn rgb_probe_text() {
        assert_eq!(format_rgb([220, 60, 60]), "R 220 V 60 B 60");
    }
}
