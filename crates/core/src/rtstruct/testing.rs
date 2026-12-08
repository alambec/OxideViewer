//! Test fixtures: the phantom structure set of `oxideviewer-seed
//! --with-rtstruct`, rebuilt without files, and the planes of its CT.

use super::{Contour, ContourKind, GeometryReference, Roi, RtStruct, StructureGeometry};
use crate::geometry::{ImagePlane, Vec3};

pub fn square(z: f64, x0: f64, x1: f64) -> Vec<Vec3> {
    vec![
        Vec3::new(x0, x0, z),
        Vec3::new(x1, x0, z),
        Vec3::new(x1, x1, z),
        Vec3::new(x0, x1, z),
    ]
}

pub fn closed(points: Vec<Vec3>) -> Contour {
    Contour {
        kind: ContourKind::ClosedPlanar,
        points,
        image: None,
    }
}

/// Regular polygon of `sides` vertices on a circle, first vertex at 0°.
pub fn polygon(sides: usize, radius: f64, z: f64) -> Vec<Vec3> {
    (0..sides)
        .map(|i| {
            let a = 2.0 * std::f64::consts::PI * i as f64 / sides as f64;
            Vec3::new(radius * a.cos(), radius * a.sin(), z)
        })
        .collect()
}

/// Series of the phantom CT: frame `F`, axial, 2 mm between slices.
pub fn axial_reference() -> GeometryReference {
    GeometryReference {
        frame_of_reference_uid: Some("F".into()),
        normal: Some(Vec3::new(0.0, 0.0, 1.0)),
        spacing: Some(2.0),
    }
}

/// Slice `k` of the phantom CT: 256 × 256, 1 mm, `z = 2k`.
pub fn ct_plane(k: usize) -> ImagePlane {
    ImagePlane {
        position: Vec3::new(-128.0, -128.0, 2.0 * k as f64),
        row_cosines: Vec3::new(1.0, 0.0, 0.0),
        col_cosines: Vec3::new(0.0, 1.0, 0.0),
        row_spacing: 1.0,
        col_spacing: 1.0,
        slice_thickness: Some(2.0),
    }
}

pub const CT_SIZE: (u32, u32) = (256, 256);

/// Sagittal plane `x` of the phantom (256 × 64: y to the right, head up).
pub fn sagittal_plane(x: f64) -> ImagePlane {
    ImagePlane {
        position: Vec3::new(x, -128.0, 126.0),
        row_cosines: Vec3::new(0.0, 1.0, 0.0),
        col_cosines: Vec3::new(0.0, 0.0, -1.0),
        row_spacing: 2.0,
        col_spacing: 1.0,
        slice_thickness: Some(1.0),
    }
}

pub const SAGITTAL_SIZE: (u32, u32) = (256, 64);

fn roi(number: i32, name: &str, kind: &str, color: Option<[u8; 3]>, contours: Vec<Contour>) -> Roi {
    Roi {
        number,
        name: name.into(),
        frame_of_reference_uid: Some("F".into()),
        color,
        interpreted_type: Some(kind.into()),
        contours,
        ..Roi::default()
    }
}

/// The seven structures of the seeded phantom.
pub fn phantom_rtstruct() -> RtStruct {
    let z = |k: usize| 2.0 * k as f64;
    let body = (0..64).map(|k| closed(polygon(128, 110.0, z(k)))).collect();
    let gtv = (18..=46)
        .map(|k| closed(polygon(64, (900.0 - (z(k) - 64.0).powi(2)).sqrt(), z(k))))
        .collect();
    let ring = (10..=15)
        .flat_map(|k| {
            [
                closed(square(z(k), 39.5, 79.5)),
                closed(square(z(k), 49.5, 69.5)),
            ]
        })
        .collect();
    let sparse = [50, 55]
        .into_iter()
        .map(|k| closed(square(z(k), -80.5, -60.5)))
        .collect();
    let mut other = roi(
        7,
        "Autre repère",
        "ORGAN",
        Some([255, 0, 255]),
        vec![closed(square(64.0, -20.5, 20.5))],
    );
    other.frame_of_reference_uid = Some("G".into());
    RtStruct {
        sop_uid: "1.2.3.9".into(),
        frame_of_reference_uids: vec!["F".into()],
        rois: vec![
            roi(1, "Corps", "EXTERNAL", Some([0, 255, 0]), body),
            roi(2, "GTV", "GTV", Some([255, 0, 0]), gtv),
            roi(3, "Anneau", "ORGAN", None, ring),
            roi(
                4,
                "Isocentre",
                "ISOCENTER",
                Some([255, 255, 255]),
                vec![Contour {
                    kind: ContourKind::Point,
                    points: vec![Vec3::new(0.0, 0.0, 64.0)],
                    image: None,
                }],
            ),
            roi(5, "Lacunaire", "AVOIDANCE", Some([255, 255, 0]), sparse),
            roi(
                6,
                "Trajet",
                "CONTROL",
                Some([0, 128, 255]),
                vec![Contour {
                    kind: ContourKind::OpenPlanar,
                    points: vec![
                        Vec3::new(-100.0, 0.0, 64.0),
                        Vec3::new(-40.0, 0.0, 64.0),
                        Vec3::new(-40.0, 40.0, 64.0),
                    ],
                    image: None,
                }],
            ),
            other,
        ],
        ..RtStruct::default()
    }
}

pub fn phantom_geometry() -> StructureGeometry {
    StructureGeometry::build(&phantom_rtstruct(), &axial_reference())
}
