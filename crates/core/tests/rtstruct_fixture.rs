//! An RT Structure Set written by another producer (rt-utils, from numpy
//! masks traced by OpenCV), read by the core: see
//! `crates/core/tests/fixtures/rtstruct/README.md`.

use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::rtstruct::{
    GeometryReference, RoiStatus, StructureGeometry, decode_rtstruct,
};

const FIXTURE: &[u8] = include_bytes!("fixtures/rtstruct/rt_utils_ring.dcm");
const FRAME: &str = "1.2.826.0.1.3680043.10.1561.1";

#[test]
fn rt_utils_structure_set_reads() {
    let rt = decode_rtstruct(FIXTURE).unwrap();
    assert!(rt.notices.is_empty(), "{:?}", rt.notices);
    assert_eq!(rt.frame_of_reference_uids, vec![FRAME.to_string()]);
    assert_eq!(
        rt.referenced_series,
        vec!["1.2.826.0.1.3680043.10.1561.3".to_string()]
    );
    assert_eq!(rt.referenced_instances.len(), 8);
    let names: Vec<&str> = rt.rois.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Anneau", "Disque"]);
    assert_eq!(rt.rois[0].color, Some([255, 0, 0]));
    assert_eq!(rt.rois[1].color, Some([0, 255, 0]));
    assert_eq!(rt.rois[0].contours.len(), 8);
}

#[test]
fn rt_utils_inner_contour_is_a_hole() {
    let rt = decode_rtstruct(FIXTURE).unwrap();
    let reference = GeometryReference {
        frame_of_reference_uid: Some(FRAME.into()),
        normal: Some(Vec3::new(0.0, 0.0, 1.0)),
        spacing: Some(2.0),
    };
    let g = StructureGeometry::build(&rt, &reference);
    assert!(g.notices.is_empty(), "{:?}", g.notices);
    let ring = g.roi(1).unwrap();
    assert_eq!(ring.status, RoiStatus::Shown);
    let offsets: Vec<f64> = ring.planes.iter().map(|p| p.offset).collect();
    assert_eq!(offsets, [4.0, 6.0, 8.0, 10.0]);
    for plane in &ring.planes {
        // Outer contour through the centres of the border pixels (19 × 19 mm),
        // the hole's contour through those around it (about 9 × 9 mm).
        assert_eq!(plane.region.0.len(), 1);
        assert_eq!(plane.region.0[0].holes.len(), 1);
        let area = plane.area_mm2();
        assert!((270.0..300.0).contains(&area), "{area}");
        assert!(
            !plane
                .region
                .contains(plane.to_plane(Vec3::new(-0.5, -0.5, plane.offset)))
        );
        assert!(
            plane
                .region
                .contains(plane.to_plane(Vec3::new(-8.0, -8.0, plane.offset)))
        );
        assert_eq!(plane.half_thickness, 1.0);
    }
    let disc = g.roi(2).unwrap();
    assert_eq!(disc.planes.len(), 4);
    let centre = disc.target_point().unwrap();
    assert!(
        (centre - Vec3::new(4.0, -4.0, 10.0)).norm() < 0.5,
        "{centre:?}"
    );
}
