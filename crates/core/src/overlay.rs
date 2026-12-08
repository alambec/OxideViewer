//! Viewport overlay text, scale bar and shared display formatting.

use dicom_dictionary_std::tags;

use crate::camera::Camera2D;
use crate::geometry::ImagePlane;
use crate::image::{ColorAdjust, VoiWindow};
use crate::mpr::Slab;
use crate::study::InstanceMeta;

/// `Family^Given^Middle^Prefix^Suffix` → `Family, Given Middle`, from the first
/// non-empty component group (alphabetic, then ideographic, then phonetic).
pub fn format_person_name(pn: &str) -> String {
    let group = pn
        .split('=')
        .find(|g| g.chars().any(|c| c != '^' && !c.is_whitespace()))
        .unwrap_or_default();
    let mut components = group.split('^').map(str::trim);
    let family = components.next().unwrap_or_default();
    let given: Vec<&str> = components.take(2).filter(|c| !c.is_empty()).collect();
    match (family.is_empty(), given.is_empty()) {
        (_, true) => family.to_owned(),
        (true, false) => given.join(" "),
        (false, false) => format!("{family}, {}", given.join(" ")),
    }
}

/// DICOM date `YYYYMMDD` → `YYYY-MM-DD`; anything else is returned unchanged.
pub fn format_da(da: &str) -> String {
    let da = da.trim();
    if da.len() == 8 && da.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &da[0..4], &da[4..6], &da[6..8])
    } else {
        da.to_owned()
    }
}

/// Text lines shown in the four corners of a viewport.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OverlayText {
    pub top_left: Vec<String>,
    pub top_right: Vec<String>,
    pub bottom_left: Vec<String>,
    pub bottom_right: Vec<String>,
}

fn non_empty(values: impl IntoIterator<Item = String>) -> Vec<String> {
    values.into_iter().filter(|v| !v.is_empty()).collect()
}

/// The brightness and contrast line of a colour image, `None` while they
/// are the identity: `Lum. +10 % · Contr. 120 %`.
pub fn color_adjust_text(color: &ColorAdjust) -> Option<String> {
    (!color.is_identity()).then(|| {
        let brightness = (color.brightness * 100.0).round();
        // No « −0 ».
        let brightness = if brightness == 0.0 { 0.0 } else { brightness };
        format!(
            "Lum. {brightness:+.0} % · Contr. {:.0} %",
            color.contrast * 100.0
        )
    })
}

/// Cosine of 10°: a plane whose normal is closer to a patient axis tells its coordinate on it.
const COS_10: f64 = 0.984_807_753_012_208;

/// Millimetres with at most one decimal (`20`, `2.5`).
fn format_mm(mm: f64) -> String {
    let r = (mm * 10.0).round() / 10.0;
    if r.fract() == 0.0 {
        format!("{r:.0}")
    } else {
        format!("{r:.1}")
    }
}

/// Corner line of a slab: `MIP 20 mm`, and while frames are missing
/// `MIP 20 mm (6/11 coupes)` (labels in French, `i18n::overlay_line` translates them).
pub fn slab_text(slab: &Slab, ready: usize, wanted: usize) -> String {
    let mut line = format!("{} {} mm", slab.mode.label(), format_mm(slab.thickness_mm));
    if ready < wanted {
        line.push_str(&format!(" ({ready}/{wanted} coupes)"));
    }
    line
}

/// The coordinate of a plane along the patient axis its normal follows: `Z:` on an axial
/// image, `Y:` on a coronal one, `X:` on a sagittal one. Within 10° of that axis only when
/// `within_10` (an MPR plane: `None` on an oblique one), else the nearest axis (an acquired
/// image, double-oblique ones included: their corner keeps a coordinate, as before BF-04).
fn position_line(plane: &ImagePlane, within_10: bool) -> Option<String> {
    let n = plane.normal();
    let p = plane.position;
    let axes = [(n.x, 'X', p.x), (n.y, 'Y', p.y), (n.z, 'Z', p.z)];
    let chosen = if within_10 {
        axes.into_iter().find(|(c, _, _)| c.abs() >= COS_10)
    } else {
        axes.into_iter()
            .filter(|(c, _, _)| c.is_finite())
            .max_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
            .filter(|(c, _, _)| c.abs() > 0.0)
    };
    chosen.map(|(_, axis, v)| format!("{axis}: {v:.1} mm"))
}

/// Corner text for frame `index` of `total`. A colour image (`color` given)
/// shows its brightness and contrast instead of the window.
///
/// - `slab`: the projection shown (BF-04) with its frames ready and wanted: `MIP 20 mm`
///   replaces `Ép.`, followed by `(6/11 coupes)` while frames are missing; nothing for fewer
///   than two wanted frames (a slab no thicker than the step shows the image itself).
/// - `oblique_deg`: the angle of a turned MPR plane from its identity plane
///   (`MprOrientation::angle_from_identity_deg`): `Oblique 30°` (rounded to the degree, not
///   below 1°), and no coordinate line.
/// - The coordinate line follows the plane: `Z:` on an axial image, `Y:` on a coronal one,
///   `X:` on a sagittal one; on an MPR plane (`oblique_deg` given) when its normal is within
///   10° of the axis, none on an oblique one; on an acquired image (`oblique_deg` `None`)
///   along the nearest axis, a double-oblique acquisition included.
#[allow(clippy::too_many_arguments)]
pub fn overlay_text(
    meta: &InstanceMeta,
    plane: Option<ImagePlane>,
    index: usize,
    total: usize,
    voi: &VoiWindow,
    camera: &Camera2D,
    color: Option<&ColorAdjust>,
    slab: Option<(Slab, usize, usize)>,
    oblique_deg: Option<f64>,
) -> OverlayText {
    let text = |tag| meta.raw.str(tag).unwrap_or_default();
    let mut bottom_left = vec![format!("Coupe {}/{}", index + 1, total)];
    match slab.filter(|&(_, _, wanted)| wanted >= 2) {
        Some((slab, ready, wanted)) => bottom_left.push(slab_text(&slab, ready, wanted)),
        None => {
            if let Some(t) = plane.and_then(|p| p.slice_thickness) {
                bottom_left.push(format!("Ép. {t} mm"));
            }
        }
    }
    let oblique = oblique_deg
        .filter(|d| d.is_finite())
        .map(|d| d.round())
        .filter(|&d| d >= 1.0);
    match (oblique, plane) {
        (Some(d), _) => bottom_left.push(format!("Oblique {d:.0}°")),
        (None, Some(plane)) => bottom_left.extend(position_line(&plane, oblique_deg.is_some())),
        (None, None) => {}
    }
    OverlayText {
        top_left: non_empty([
            format_person_name(&text(tags::PATIENT_NAME)),
            text(tags::PATIENT_ID),
            format_da(&text(tags::STUDY_DATE)),
        ]),
        top_right: non_empty([
            text(tags::STUDY_DESCRIPTION),
            text(tags::SERIES_DESCRIPTION),
        ]),
        bottom_left,
        bottom_right: match color {
            None => Some(format!("W: {:.0} C: {:.0}", voi.width, voi.center)),
            Some(color) => color_adjust_text(color),
        }
        .into_iter()
        .chain([format!("Zoom: {:.0} %", camera.scale * 100.0)])
        .collect(),
    }
}

/// Longest round length (1, 2 or 5 × 10ⁿ mm) that fits in `target_px`, as
/// `(length in screen pixels, label)`.
pub fn scale_bar(mm_per_screen_px: f64, target_px: f64) -> (f64, String) {
    let max_mm = mm_per_screen_px * target_px;
    if !(max_mm > 0.0 && max_mm.is_finite()) {
        return (0.0, String::new());
    }
    let decade = 10f64.powf(max_mm.log10().floor());
    let mm = [5.0, 2.0, 1.0]
        .into_iter()
        .map(|k| k * decade)
        .find(|&mm| mm <= max_mm + 1e-9)
        .unwrap_or(decade);
    let label = if mm >= 10.0 {
        format!("{} cm", mm / 10.0)
    } else {
        format!("{mm} mm")
    };
    (mm / mm_per_screen_px, label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::Camera2D;
    use crate::geometry::Vec3;
    use crate::image::VoiFunction;
    use crate::json::DicomJson;
    use serde_json::json;

    #[test]
    fn format_person_name_variants() {
        assert_eq!(format_person_name("Doe^John"), "Doe, John");
        assert_eq!(format_person_name("Doe^John^Paul^Dr^III"), "Doe, John Paul");
        assert_eq!(format_person_name("Doe"), "Doe");
        assert_eq!(format_person_name(""), "");
        assert_eq!(format_person_name("^John"), "John");
        assert_eq!(
            format_person_name("Yamada^Tarou=山田^太郎"),
            "Yamada, Tarou"
        );
    }

    #[test]
    fn format_person_name_falls_back_to_first_non_empty_group() {
        assert_eq!(format_person_name("=山田^太郎"), "山田, 太郎");
        assert_eq!(format_person_name("==やまだ^たろう"), "やまだ, たろう");
    }

    #[test]
    fn format_da_variants() {
        assert_eq!(format_da("20240115"), "2024-01-15");
        assert_eq!(format_da("2024"), "2024");
        assert_eq!(format_da(""), "");
    }

    #[test]
    fn overlay_text_corners() {
        let meta = InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": ["3"]},
                "00100010": {"vr": "PN", "Value": [{"Alphabetic": "Doe^John"}]},
                "00100020": {"vr": "LO", "Value": ["PID1"]},
                "00080020": {"vr": "DA", "Value": ["20240115"]},
                "00081030": {"vr": "LO", "Value": ["Thorax"]},
                "0008103E": {"vr": "LO", "Value": ["Axial 2mm"]},
                "00180050": {"vr": "DS", "Value": [2]},
                "00200032": {"vr": "DS", "Value": [0, 0, 7.5]},
                "00200037": {"vr": "DS", "Value": [1, 0, 0, 0, 1, 0]},
                "00280030": {"vr": "DS", "Value": [1, 1]}
            }))
            .unwrap(),
        )
        .unwrap();
        let voi = VoiWindow {
            center: 40.0,
            width: 400.0,
            function: VoiFunction::Linear,
        };
        let mut camera = Camera2D::fit((10, 10), (15.0, 15.0), 1.0);
        camera.scale = 1.5;
        let t = overlay_text(&meta, meta.plane, 3, 64, &voi, &camera, None, None, None);
        assert_eq!(t.top_left, ["Doe, John", "PID1", "2024-01-15"]);
        assert_eq!(t.top_right, ["Thorax", "Axial 2mm"]);
        assert_eq!(t.bottom_left, ["Coupe 4/64", "Ép. 2 mm", "Z: 7.5 mm"]);
        assert_eq!(t.bottom_right, ["W: 400 C: 40", "Zoom: 150 %"]);
    }

    /// An instance of the overlay tests, on `plane`.
    fn image_on(plane: Option<ImagePlane>) -> InstanceMeta {
        let mut meta = InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": ["3"]}
            }))
            .unwrap(),
        )
        .unwrap();
        meta.plane = plane;
        meta
    }

    fn plane(row: Vec3, col: Vec3, position: Vec3) -> ImagePlane {
        ImagePlane {
            position,
            row_cosines: row,
            col_cosines: col,
            row_spacing: 1.0,
            col_spacing: 1.0,
            slice_thickness: Some(2.0),
        }
    }

    fn bottom_left(
        p: ImagePlane,
        slab: Option<(Slab, usize, usize)>,
        oblique: Option<f64>,
    ) -> Vec<String> {
        let voi = VoiWindow::from_min_max(0.0, 1.0);
        let camera = Camera2D::fit((1, 1), (1.0, 1.0), 1.0);
        overlay_text(
            &image_on(Some(p)),
            Some(p),
            4,
            64,
            &voi,
            &camera,
            None,
            slab,
            oblique,
        )
        .bottom_left
    }

    const AXIAL: (Vec3, Vec3) = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));

    #[test]
    fn overlay_text_slab() {
        use crate::mpr::SlabMode;
        let axial = plane(AXIAL.0, AXIAL.1, Vec3::new(-128.0, -128.0, 64.0));
        assert_eq!(
            bottom_left(axial, None, None),
            ["Coupe 5/64", "Ép. 2 mm", "Z: 64.0 mm"]
        );
        for (mode, t, text) in [
            (SlabMode::Mip, 20.0, "MIP 20 mm"),
            (SlabMode::MinIp, 5.0, "MinIP 5 mm"),
            (SlabMode::Mean, 10.0, "Moy. 10 mm"),
            (SlabMode::Mean, 7.25, "Moy. 7.3 mm"),
        ] {
            let slab = Slab::new(mode, t).unwrap();
            assert_eq!(
                bottom_left(axial, Some((slab, 11, 11)), None),
                ["Coupe 5/64", text, "Z: 64.0 mm"]
            );
        }
        // A slab of one frame is the image itself: the corner says nothing of it.
        let thin = Slab::new(SlabMode::Mip, 3.0).unwrap();
        assert_eq!(bottom_left(axial, Some((thin, 1, 1)), None)[1], "Ép. 2 mm");
    }

    #[test]
    fn overlay_text_partial_slab() {
        let axial = plane(AXIAL.0, AXIAL.1, Vec3::new(-128.0, -128.0, 64.0));
        let slab = Slab::new(crate::mpr::SlabMode::Mip, 20.0).unwrap();
        assert_eq!(
            bottom_left(axial, Some((slab, 6, 11)), None)[1],
            "MIP 20 mm (6/11 coupes)"
        );
    }

    #[test]
    fn overlay_text_oblique() {
        let t = 30f64.to_radians();
        let turned = plane(
            Vec3::new(t.cos(), t.sin(), 0.0),
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(-100.0, 20.0, 127.0),
        );
        assert_eq!(
            bottom_left(turned, None, Some(29.6)),
            ["Coupe 5/64", "Ép. 2 mm", "Oblique 30°"]
        );
        // At the identity, or below a degree: nothing.
        let coronal = plane(
            AXIAL.0,
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(-128.0, 3.0, 127.0),
        );
        for angle in [None, Some(0.0), Some(0.4), Some(f64::NAN)] {
            assert_eq!(
                bottom_left(coronal, None, angle),
                ["Coupe 5/64", "Ép. 2 mm", "Y: 3.0 mm"]
            );
        }
    }

    #[test]
    fn overlay_text_has_no_z_on_a_non_axial_plane() {
        let down = Vec3::new(0.0, 0.0, -1.0);
        let at = Vec3::new(-12.5, 30.25, 127.0);
        let line = |row: Vec3, col: Vec3| bottom_left(plane(row, col, at), None, None).pop();
        assert_eq!(line(AXIAL.0, AXIAL.1).unwrap(), "Z: 127.0 mm");
        assert_eq!(line(AXIAL.0, down).unwrap(), "Y: 30.2 mm");
        assert_eq!(line(Vec3::new(0.0, 1.0, 0.0), down).unwrap(), "X: -12.5 mm");
        // An acquired axial image tilted by 5° or 30° (a double-oblique MR) keeps its Z, the
        // nearest axis; an MPR plane of that tilt at its identity (an oblique volume's lattice)
        // none past 10°, as an oblique plane.
        for (deg, mpr_z) in [(5f64, true), (30.0, false)] {
            let t = deg.to_radians();
            let col = Vec3::new(0.0, t.cos(), t.sin());
            let last = line(AXIAL.0, col).unwrap();
            assert!(last.starts_with("Z: "), "{deg}: {last}");
            let mpr = bottom_left(plane(AXIAL.0, col, at), None, Some(0.0));
            assert_eq!(
                mpr.last().unwrap().starts_with("Z: "),
                mpr_z,
                "{deg}: {mpr:?}"
            );
        }
        // Tilted by 60° about x: nearer the coronal axis.
        let t = 60f64.to_radians();
        let last = line(AXIAL.0, Vec3::new(0.0, t.cos(), t.sin())).unwrap();
        assert!(last.starts_with("Y: "), "{last}");
    }

    #[test]
    fn overlay_text_omits_unknown_values() {
        let meta = InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": ["3"]}
            }))
            .unwrap(),
        )
        .unwrap();
        let voi = VoiWindow {
            center: 0.0,
            width: 1.0,
            function: VoiFunction::Linear,
        };
        let t = overlay_text(
            &meta,
            meta.plane,
            0,
            1,
            &voi,
            &Camera2D::fit((1, 1), (1.0, 1.0), 1.0),
            None,
            None,
            None,
        );
        assert!(t.top_left.is_empty() && t.top_right.is_empty());
        assert_eq!(t.bottom_left, ["Coupe 1/1"]);
    }

    #[test]
    fn overlay_text_colour_adjust() {
        let meta = InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": ["3"]}
            }))
            .unwrap(),
        )
        .unwrap();
        let voi = VoiWindow::from_min_max(0.0, 255.0);
        let camera = Camera2D::fit((1, 1), (1.0, 1.0), 1.0);
        let adjust = ColorAdjust::new(0.1, 1.2);
        let t = overlay_text(&meta, None, 0, 1, &voi, &camera, Some(&adjust), None, None);
        assert_eq!(t.bottom_right, ["Lum. +10 % · Contr. 120 %", "Zoom: 100 %"]);
        assert_eq!(
            color_adjust_text(&ColorAdjust::new(-0.25, 0.5)).unwrap(),
            "Lum. -25 % · Contr. 50 %"
        );
        assert_eq!(
            color_adjust_text(&ColorAdjust::new(0.001, 2.0)).unwrap(),
            "Lum. +0 % · Contr. 200 %"
        );
    }

    #[test]
    fn overlay_text_colour_identity_is_silent() {
        let meta = InstanceMeta::from_json(
            &DicomJson::from_value(json!({
                "0020000D": {"vr": "UI", "Value": ["1"]},
                "0020000E": {"vr": "UI", "Value": ["2"]},
                "00080018": {"vr": "UI", "Value": ["3"]}
            }))
            .unwrap(),
        )
        .unwrap();
        let voi = VoiWindow::from_min_max(0.0, 255.0);
        let camera = Camera2D::fit((1, 1), (1.0, 1.0), 1.0);
        let t = overlay_text(
            &meta,
            None,
            0,
            1,
            &voi,
            &camera,
            Some(&ColorAdjust::IDENTITY),
            None,
            None,
        );
        assert_eq!(t.bottom_right, ["Zoom: 100 %"]);
    }

    #[test]
    fn scale_bar_picks_round_lengths() {
        assert_eq!(scale_bar(0.5, 100.0), (100.0, "5 cm".to_string()));
        let (px, label) = scale_bar(0.37, 100.0);
        assert!((px - 20.0 / 0.37).abs() < 1e-9);
        assert_eq!(label, "2 cm");
        let (px, label) = scale_bar(3.0, 100.0);
        assert!((px - 200.0 / 3.0).abs() < 1e-9);
        assert_eq!(label, "20 cm");
        assert_eq!(scale_bar(0.05, 100.0).1, "5 mm");
        assert_eq!(scale_bar(0.0, 100.0), (0.0, String::new()));
    }
}
