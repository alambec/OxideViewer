//! DICOM Structured Reports: a generic content tree, its encoding as a
//! Comprehensive 3D SR instance and its decoding, plus the TID 1500
//! (Measurement Report) mapping of annotations in `tid1500`.

pub mod decode;
pub mod encode;
pub mod tid1500;
pub mod view;

pub use decode::{SrDocument, SrHeaderInfo, Verifier, decode_sr};
pub use encode::{EncodedSr, Evidence, SrError, SrOptions, encode_sr};

use crate::geometry::Vec3;
use crate::seg::Code;

/// How a content item relates to its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relationship {
    Contains,
    HasAcqContext,
    HasConceptMod,
    HasObsContext,
    HasProperties,
    InferredFrom,
    SelectedFrom,
}

impl Relationship {
    pub fn as_dicom(self) -> &'static str {
        match self {
            Relationship::Contains => "CONTAINS",
            Relationship::HasAcqContext => "HAS ACQ CONTEXT",
            Relationship::HasConceptMod => "HAS CONCEPT MOD",
            Relationship::HasObsContext => "HAS OBS CONTEXT",
            Relationship::HasProperties => "HAS PROPERTIES",
            Relationship::InferredFrom => "INFERRED FROM",
            Relationship::SelectedFrom => "SELECTED FROM",
        }
    }

    pub fn parse(value: &str) -> Option<Relationship> {
        Some(match value {
            "CONTAINS" => Relationship::Contains,
            "HAS ACQ CONTEXT" => Relationship::HasAcqContext,
            "HAS CONCEPT MOD" => Relationship::HasConceptMod,
            "HAS OBS CONTEXT" => Relationship::HasObsContext,
            "HAS PROPERTIES" => Relationship::HasProperties,
            "INFERRED FROM" => Relationship::InferredFrom,
            "SELECTED FROM" => Relationship::SelectedFrom,
            _ => return None,
        })
    }
}

/// Reference to an image (or a segment of a segmentation) from an IMAGE item.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImageRef {
    pub sop_class_uid: String,
    pub sop_instance_uid: String,
    /// 1-based frames of a multi-frame image; empty means all of them.
    pub frames: Vec<u32>,
    /// Segment of a SEG instance.
    pub segment: Option<u16>,
    /// Presentation state to display the image with (Image Reference
    /// Macro, PS3.3 C.18.3.1.1: a Referenced SOP Sequence nested in the
    /// image's), as a Key Object Selection writes it.
    pub presentation: Option<CompositeRef>,
}

/// Reference to any composite object (e.g. an ANN instance) from a
/// COMPOSITE item.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompositeRef {
    pub sop_class_uid: String,
    pub sop_instance_uid: String,
}

/// Value of a content item.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentValue {
    Container,
    Text(String),
    Code(Code),
    /// Value and units (UCUM code).
    Num(f64, Code),
    UidRef(String),
    PersonName(String),
    Image(ImageRef),
    Composite(CompositeRef),
    /// 2D coordinates `(column, row)` in the image selected by a child
    /// IMAGE item; DICOM graphic type (POINT, POLYLINE, ELLIPSE…).
    Scoord {
        graphic_type: String,
        points: Vec<(f64, f64)>,
    },
    /// DICOM `DATE` (raw `YYYYMMDD`).
    Date(String),
    /// DICOM `TIME` (raw `HHMMSS[.ffffff]`).
    Time(String),
    /// DICOM `DATETIME` (raw).
    DateTime(String),
    /// NUM item without a measured value, or with a qualifier explaining
    /// its absence.
    NumMissing {
        qualifier: Option<Code>,
    },
    /// NUM item whose measured value comes with a Numeric Value Qualifier
    /// (e.g. « Value out of range »).
    NumQualified {
        value: f64,
        unit: Code,
        qualifier: Code,
    },
    /// 3D coordinates in the frame of reference `frame_of_reference_uid`.
    Scoord3d {
        graphic_type: String,
        points: Vec<Vec3>,
        frame_of_reference_uid: String,
    },
    /// By-reference item: the `ReferencedContentItemIdentifier` path.
    Reference(Vec<u32>),
    /// Value type this model does not interpret (e.g. `WAVEFORM`, `TCOORD`).
    Other(String),
}

impl ContentValue {
    pub fn value_type(&self) -> &str {
        match self {
            ContentValue::Container => "CONTAINER",
            ContentValue::Text(_) => "TEXT",
            ContentValue::Code(_) => "CODE",
            ContentValue::Num(..) => "NUM",
            ContentValue::UidRef(_) => "UIDREF",
            ContentValue::PersonName(_) => "PNAME",
            ContentValue::Image(_) => "IMAGE",
            ContentValue::Composite(_) => "COMPOSITE",
            ContentValue::Scoord { .. } => "SCOORD",
            ContentValue::Date(_) => "DATE",
            ContentValue::Time(_) => "TIME",
            ContentValue::DateTime(_) => "DATETIME",
            ContentValue::NumMissing { .. } | ContentValue::NumQualified { .. } => "NUM",
            ContentValue::Scoord3d { .. } => "SCOORD3D",
            ContentValue::Reference(_) => "",
            ContentValue::Other(t) => t,
        }
    }
}

/// One node of an SR content tree.
#[derive(Debug, Clone, PartialEq)]
pub struct ContentItem {
    /// Relationship with the parent (ignored for the root).
    pub relationship: Relationship,
    /// Concept name; `None` only for unnamed IMAGE items.
    pub concept: Option<Code>,
    pub value: ContentValue,
    /// `ContinuityOfContent == CONTINUOUS` (containers).
    pub continuous: bool,
    pub children: Vec<ContentItem>,
}

impl ContentItem {
    pub fn new(relationship: Relationship, concept: Code, value: ContentValue) -> ContentItem {
        ContentItem {
            relationship,
            concept: Some(concept),
            value,
            continuous: false,
            children: Vec::new(),
        }
    }

    pub fn container(
        relationship: Relationship,
        concept: Code,
        children: Vec<ContentItem>,
    ) -> ContentItem {
        ContentItem {
            children,
            ..ContentItem::new(relationship, concept, ContentValue::Container)
        }
    }

    pub fn with_children(mut self, children: Vec<ContentItem>) -> ContentItem {
        self.children = children;
        self
    }

    /// Whether the concept name is `code` (same value and scheme).
    pub fn is(&self, code: &Code) -> bool {
        self.concept
            .as_ref()
            .is_some_and(|c| c.value == code.value && c.scheme == code.scheme)
    }

    /// First child named `code`.
    pub fn child(&self, code: &Code) -> Option<&ContentItem> {
        self.children.iter().find(|c| c.is(code))
    }

    /// Every child named `code`.
    pub fn children_named(&self, code: Code) -> impl Iterator<Item = &ContentItem> {
        self.children.iter().filter(move |c| c.is(&code))
    }

    pub fn text(&self) -> Option<&str> {
        match &self.value {
            ContentValue::Text(t) | ContentValue::UidRef(t) | ContentValue::PersonName(t) => {
                Some(t)
            }
            _ => None,
        }
    }

    pub fn code(&self) -> Option<&Code> {
        match &self.value {
            ContentValue::Code(c) => Some(c),
            _ => None,
        }
    }

    /// Every item of the subtree, depth first.
    pub fn walk(&self) -> Vec<&ContentItem> {
        let mut out = vec![self];
        for c in &self.children {
            out.extend(c.walk());
        }
        out
    }
}

/// Codes used by the reports.
pub mod codes {
    use crate::seg::Code;

    fn dcm(value: &str, meaning: &str) -> Code {
        Code::new(value, "DCM", meaning)
    }
    fn sct(value: &str, meaning: &str) -> Code {
        Code::new(value, "SCT", meaning)
    }
    pub fn ucum(value: &str, meaning: &str) -> Code {
        Code::new(value, "UCUM", meaning)
    }

    /// TID 2010 row 3: the description of a Key Object Selection.
    pub fn key_object_description() -> Code {
        dcm("113012", "Key Object Description")
    }
    pub fn measurement_report() -> Code {
        dcm("126000", "Imaging Measurement Report")
    }
    pub fn language() -> Code {
        dcm("121049", "Language of Content Item and Descendants")
    }
    pub fn french() -> Code {
        Code::new("fr", "RFC5646", "French")
    }
    pub fn observer_type() -> Code {
        dcm("121005", "Observer Type")
    }
    pub fn person() -> Code {
        dcm("121006", "Person")
    }
    pub fn device() -> Code {
        dcm("121007", "Device")
    }
    pub fn person_observer_name() -> Code {
        dcm("121008", "Person Observer Name")
    }
    pub fn device_observer_uid() -> Code {
        dcm("121012", "Device Observer UID")
    }
    pub fn device_observer_name() -> Code {
        dcm("121013", "Device Observer Name")
    }
    pub fn procedure_reported() -> Code {
        dcm("121058", "Procedure reported")
    }
    pub fn imaging_procedure() -> Code {
        sct("363679005", "Imaging procedure")
    }
    pub fn image_library() -> Code {
        dcm("111028", "Image Library")
    }
    pub fn image_library_group() -> Code {
        dcm("126200", "Image Library Group")
    }
    pub fn imaging_measurements() -> Code {
        dcm("126010", "Imaging Measurements")
    }
    pub fn measurement_group() -> Code {
        dcm("125007", "Measurement Group")
    }
    pub fn tracking_identifier() -> Code {
        dcm("112039", "Tracking Identifier")
    }
    pub fn tracking_uid() -> Code {
        dcm("112040", "Tracking Unique Identifier")
    }
    pub fn image_region() -> Code {
        dcm("111030", "Image Region")
    }
    pub fn finding() -> Code {
        dcm("121071", "Finding")
    }
    pub fn comment() -> Code {
        dcm("121106", "Comment")
    }
    pub fn referenced_segment() -> Code {
        dcm("121191", "Referenced Segment")
    }
    pub fn referenced_segmentation_frame() -> Code {
        dcm("121214", "Referenced Segmentation Frame")
    }
    pub fn source_series() -> Code {
        dcm("121232", "Source series for segmentation")
    }
    /// TID 1500 container of the evaluations of the whole report (row 10).
    pub fn qualitative_evaluations() -> Code {
        Code::new("C0034375", "UMLS", "Qualitative Evaluations")
    }
    pub fn no_abnormality_detected() -> Code {
        sct("281900007", "No abnormality detected")
    }
    /// No PS3.16 code names a reference to a Microscopy Bulk Simple
    /// Annotations instance or one of its annotation groups: private codes
    /// of the viewer's scheme.
    pub fn referenced_annotations() -> Code {
        Code::new("ANNREF", "99OXIDEVIEWER", "Referenced bulk annotations")
    }
    pub fn annotation_group_uid() -> Code {
        Code::new("ANNGROUP", "99OXIDEVIEWER", "Annotation Group UID")
    }
    pub fn length() -> Code {
        sct("410668003", "Length")
    }
    pub fn angle() -> Code {
        sct("1483009", "Angle")
    }
    pub fn area() -> Code {
        sct("42798000", "Area")
    }
    pub fn mean() -> Code {
        sct("373098007", "Mean")
    }
    pub fn standard_deviation() -> Code {
        sct("386136009", "Standard Deviation")
    }
    pub fn minimum() -> Code {
        sct("255605001", "Minimum")
    }
    pub fn maximum() -> Code {
        sct("56851009", "Maximum")
    }
    pub fn volume() -> Code {
        sct("118565006", "Volume")
    }
    /// CID 218 / 7550.
    pub fn cobb_angle() -> Code {
        sct("285285000", "Cobb angle")
    }
    /// Concept of the coordinates a NUM is inferred from (TID 320, as
    /// highdicom's `CoordinatesForMeasurement`).
    pub fn source() -> Code {
        sct("260753009", "Source")
    }
    /// TID 300 row 4: the image a NUM was measured on.
    pub fn source_of_measurement() -> Code {
        dcm("121112", "Source of Measurement")
    }
    /// TID 300 row 2 (values from CID 7464: Mean, Maximum…).
    pub fn derivation() -> Code {
        dcm("121401", "Derivation")
    }
    /// CID 7180 quantities of a modality value.
    pub fn attenuation_coefficient() -> Code {
        dcm("112031", "Attenuation Coefficient")
    }
    pub fn mr_signal_intensity() -> Code {
        dcm("110852", "MR signal intensity")
    }
    pub fn suvbw() -> Code {
        dcm("126401", "SUVbw")
    }
    pub fn nm_tomographic_activity() -> Code {
        dcm("110821", "Nuclear Medicine Tomographic Activity")
    }
    pub fn absorbed_dose() -> Code {
        dcm("128513", "Absorbed Dose")
    }
    /// Plane of a measurement drawn on an MPR plane (`tid1500::MprPlaneRef`,
    /// a JSON TEXT): no PS3.16 concept describes a reformatted plane.
    pub fn mpr_plane() -> Code {
        Code::new("MPRPLANE", "99OXIDEVIEWER", "MPR plane")
    }
    pub fn long_axis() -> Code {
        sct("103339001", "Long Axis")
    }
    pub fn short_axis() -> Code {
        sct("103340004", "Short Axis")
    }
    pub fn mean_diameter() -> Code {
        Code::new("MEANDIAM", "99OXIDEVIEWER", "Mean diameter")
    }
    pub fn solid_volume() -> Code {
        Code::new("SOLIDVOL", "99OXIDEVIEWER", "Solid component volume")
    }
    pub fn solid_mean_diameter() -> Code {
        Code::new(
            "SOLIDDIAM",
            "99OXIDEVIEWER",
            "Solid component mean diameter",
        )
    }
}
