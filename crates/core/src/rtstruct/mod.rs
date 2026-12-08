//! RT Structure Sets (`RTSTRUCT`, PS3.3 A.19): radiotherapy structures as
//! planar contours in patient coordinates, read only.
//!
//! - [`decode`]: Part 10 → [`RtStruct`] (header, references, structures,
//!   contours), never a panic on a malformed file;
//! - [`encode`]: the reverse, for the phantom seed and tests (the viewer never
//!   writes structure sets);
//! - [`geometry`]: contours grouped by plane into even-odd regions with a
//!   slice thickness;
//! - [`section`]: the cut of a structure by any image plane (native slice or
//!   reformatted plane), in continuous image coordinates.

pub mod decode;
pub mod encode;
pub mod geometry;
pub mod section;
#[cfg(test)]
pub(crate) mod testing;

pub use decode::{RtStructError, decode_rtstruct};
pub use encode::{RtStructContext, encode_rtstruct};
pub use geometry::{
    ContourPlane, GeometryReference, PlaneLine, RoiGeometry, RoiStatus, StructureGeometry,
};
pub use section::{RoiSection, section, section_area_mm2};

use crate::geometry::Vec3;
use crate::seg::model::SEGMENT_COLORS;

/// RT Structure Set Storage.
pub const RTSTRUCT_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.481.3";

/// One structure set instance.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RtStruct {
    pub sop_uid: String,
    pub series_uid: String,
    pub study_uid: String,
    pub instance_number: Option<i32>,
    /// Structure Set Label (required by the standard, may be empty in practice).
    pub label: String,
    pub name: String,
    pub description: String,
    /// Structure Set Date (`YYYYMMDD`) and Time (`HHMMSS.f`).
    pub date: String,
    pub time: String,
    /// Frames of reference of the Referenced Frame of Reference Sequence.
    pub frame_of_reference_uids: Vec<String>,
    /// Series named by the RT Referenced Series Sequence.
    pub referenced_series: Vec<String>,
    /// Images named by the Contour Image Sequences (structure set level and
    /// contours), without duplicates, in order of appearance.
    pub referenced_instances: Vec<String>,
    pub rois: Vec<Roi>,
    pub notices: Vec<RtNotice>,
}

impl RtStruct {
    /// The same structure set without its contour points (what the viewer
    /// keeps next to the geometry).
    pub fn without_contours(&self) -> RtStruct {
        RtStruct {
            rois: self
                .rois
                .iter()
                .map(|r| Roi {
                    contours: Vec::new(),
                    ..r.clone()
                })
                .collect(),
            ..self.clone()
        }
    }

    /// Label shown for the structure set: label, else name, else description.
    pub fn title(&self) -> &str {
        [&self.label, &self.name, &self.description]
            .into_iter()
            .find(|s| !s.trim().is_empty())
            .map(|s| s.trim())
            .unwrap_or("")
    }
}

/// One structure (ROI).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Roi {
    pub number: i32,
    pub name: String,
    pub description: String,
    pub generation_algorithm: String,
    pub frame_of_reference_uid: Option<String>,
    /// ROI Display Color, if given.
    pub color: Option<[u8; 3]>,
    /// RT ROI Interpreted Type (`EXTERNAL`, `GTV`, `PTV`, `ORGAN`…).
    pub interpreted_type: Option<String>,
    pub contours: Vec<Contour>,
}

impl Roi {
    /// Display colour: the ROI Display Color, else a segment colour picked by
    /// the structure's rank in the set.
    pub fn display_color(&self, rank: usize) -> [u8; 3] {
        self.color
            .unwrap_or(SEGMENT_COLORS[rank % SEGMENT_COLORS.len()])
    }

    /// The external contour of the patient (body outline).
    pub fn is_external(&self) -> bool {
        self.interpreted_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("EXTERNAL"))
    }
}

/// One contour of a structure.
#[derive(Debug, Clone, PartialEq)]
pub struct Contour {
    pub kind: ContourKind,
    pub points: Vec<Vec3>,
    /// SOP Instance UID of the image the contour was drawn on, if given.
    pub image: Option<String>,
}

/// Contour Geometric Type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContourKind {
    ClosedPlanar,
    ClosedPlanarXor,
    OpenPlanar,
    OpenNonplanar,
    Point,
    Other(String),
}

impl ContourKind {
    pub fn parse(value: &str) -> ContourKind {
        match value.trim() {
            "CLOSED_PLANAR" => ContourKind::ClosedPlanar,
            "CLOSEDPLANAR_XOR" => ContourKind::ClosedPlanarXor,
            "OPEN_PLANAR" => ContourKind::OpenPlanar,
            "OPEN_NONPLANAR" => ContourKind::OpenNonplanar,
            "POINT" => ContourKind::Point,
            other => ContourKind::Other(other.to_string()),
        }
    }

    pub fn as_dicom(&self) -> &str {
        match self {
            ContourKind::ClosedPlanar => "CLOSED_PLANAR",
            ContourKind::ClosedPlanarXor => "CLOSEDPLANAR_XOR",
            ContourKind::OpenPlanar => "OPEN_PLANAR",
            ContourKind::OpenNonplanar => "OPEN_NONPLANAR",
            ContourKind::Point => "POINT",
            ContourKind::Other(s) => s,
        }
    }

    pub fn is_closed(&self) -> bool {
        matches!(
            self,
            ContourKind::ClosedPlanar | ContourKind::ClosedPlanarXor
        )
    }
}

/// Something read but skipped or approximated, shown under the structure set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RtNotice {
    /// Contour Data with a length that is not a multiple of 3, or a value
    /// that is not a finite number: the contour is skipped.
    MalformedContour { roi: i32, index: usize },
    /// Number of Contour Points differs from the points read (kept).
    PointCount { roi: i32, index: usize },
    /// Structure without an ROI Contour item.
    MissingContours { roi: i32 },
    /// ROI Contour item for a structure that is not declared.
    OrphanContours { roi: i32 },
    /// Contour of a type that is not drawn (`OPEN_NONPLANAR`, unknown).
    UnsupportedKind { roi: i32, kind: String },
    /// Closed contour farther than 0.5 mm from a plane, or degenerate.
    NonPlanar { roi: i32, index: usize },
}

impl RtNotice {
    pub fn roi(&self) -> i32 {
        match self {
            RtNotice::MalformedContour { roi, .. }
            | RtNotice::PointCount { roi, .. }
            | RtNotice::MissingContours { roi }
            | RtNotice::OrphanContours { roi }
            | RtNotice::UnsupportedKind { roi, .. }
            | RtNotice::NonPlanar { roi, .. } => *roi,
        }
    }

    /// French message (translated by the viewer).
    pub fn message(&self) -> String {
        match self {
            RtNotice::MalformedContour { roi, index } => {
                format!("Structure {roi} : contour {} illisible, ignoré", index + 1)
            }
            RtNotice::PointCount { roi, index } => format!(
                "Structure {roi} : nombre de points du contour {} incohérent",
                index + 1
            ),
            RtNotice::MissingContours { roi } => format!("Structure {roi} : aucun contour"),
            RtNotice::OrphanContours { roi } => {
                format!("Contours d'une structure {roi} non déclarée, ignorés")
            }
            RtNotice::UnsupportedKind { roi, kind } => {
                format!("Structure {roi} : contours {kind} non affichés")
            }
            RtNotice::NonPlanar { roi, index } => {
                format!("Structure {roi} : contour {} non plan, ignoré", index + 1)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_color_falls_back_to_segment_colors() {
        let roi = Roi::default();
        assert_eq!(roi.display_color(0), SEGMENT_COLORS[0]);
        assert_eq!(roi.display_color(9), SEGMENT_COLORS[1]);
        let red = Roi {
            color: Some([255, 0, 0]),
            ..Roi::default()
        };
        assert_eq!(red.display_color(3), [255, 0, 0]);
    }

    #[test]
    fn closedplanar_xor_and_unknown_kinds_parse() {
        assert_eq!(
            ContourKind::parse("CLOSEDPLANAR_XOR"),
            ContourKind::ClosedPlanarXor
        );
        assert_eq!(ContourKind::parse(" POINT "), ContourKind::Point);
        assert_eq!(ContourKind::parse("FOO"), ContourKind::Other("FOO".into()));
        for k in [
            "CLOSED_PLANAR",
            "CLOSEDPLANAR_XOR",
            "OPEN_PLANAR",
            "OPEN_NONPLANAR",
            "POINT",
        ] {
            assert_eq!(ContourKind::parse(k).as_dicom(), k);
        }
    }

    #[test]
    fn title_prefers_the_label() {
        let mut rt = RtStruct {
            name: "Nom".into(),
            ..RtStruct::default()
        };
        assert_eq!(rt.title(), "Nom");
        rt.label = " Plan ".into();
        assert_eq!(rt.title(), "Plan");
    }
}
