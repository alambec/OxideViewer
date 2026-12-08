//! DICOM Presentation States (PR): model of what a state says about the images it references.

mod decode;
mod geometry;
mod graphics;
mod palette;
mod resolve;
mod shutter;
mod summary;

pub use decode::{PrError, decode_pr};
pub use geometry::{
    camera_rotation, circle_points, display_to_image, displayed_rect, ellipse_points,
    interpolated_points, pr_camera,
};
pub use resolve::{ImagePresentation, display_inverted, voi_on_image_values};
pub use shutter::{overlay_labels, shutter_mask, shutter_rgb};
pub use summary::{PresentationSummary, order_newest_first};

use std::sync::Arc;

use crate::image::{ModalityLut, VoiWindow};

/// Grayscale Softcopy Presentation State Storage.
pub const GSPS_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.11.1";
/// Color Softcopy Presentation State Storage.
pub const COLOR_PS_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.11.2";
/// Pseudo-Color Softcopy Presentation State Storage.
pub const PSEUDO_COLOR_PS_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.11.3";
/// Blending Softcopy Presentation State Storage (not supported).
pub const BLENDING_PS_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.11.4";
/// XA/XRF Grayscale Softcopy Presentation State Storage.
pub const XA_XRF_GSPS_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.11.5";

/// Kind of presentation state, from its SOP class.
#[derive(Debug, Clone, PartialEq)]
pub enum PrKind {
    Grayscale,
    Color,
    PseudoColor,
    XaXrf,
    /// Another `1.2.840.10008.5.1.4.1.1.11.x` class (kept as its UID).
    Unsupported(String),
}

impl PrKind {
    /// Kind of `sop_class`, `None` if it is not a presentation state class.
    pub fn of(sop_class: &str) -> Option<PrKind> {
        let sop_class = sop_class.trim();
        if !sop_class.starts_with("1.2.840.10008.5.1.4.1.1.11.") {
            return None;
        }
        Some(match sop_class {
            GSPS_SOP_CLASS => PrKind::Grayscale,
            COLOR_PS_SOP_CLASS => PrKind::Color,
            PSEUDO_COLOR_PS_SOP_CLASS => PrKind::PseudoColor,
            XA_XRF_GSPS_SOP_CLASS => PrKind::XaXrf,
            other => PrKind::Unsupported(other.to_string()),
        })
    }

    /// Whether the viewer can display this kind.
    pub fn is_supported(&self) -> bool {
        !matches!(self, PrKind::Unsupported(_))
    }
}

/// An instance (and optionally some of its frames) referenced by a state.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageSelector {
    pub series_uid: String,
    pub sop_uid: String,
    /// 1-based frame numbers; empty means every frame.
    pub frames: Vec<u32>,
}

impl ImageSelector {
    /// Whether this selector covers `frame` (1-based) of instance `sop_uid`.
    pub fn matches(&self, sop_uid: &str, frame: u32) -> bool {
        self.sop_uid == sop_uid && (self.frames.is_empty() || self.frames.contains(&frame))
    }
}

/// A value that applies only to the listed images (all images if the list is empty).
#[derive(Debug, Clone, PartialEq)]
pub struct Scoped<T> {
    pub images: Vec<ImageSelector>,
    pub value: T,
}

impl<T> Scoped<T> {
    /// Whether the value applies to `frame` (1-based) of instance `sop_uid`.
    pub fn applies_to(&self, sop_uid: &str, frame: u32) -> bool {
        self.images.is_empty() || self.images.iter().any(|i| i.matches(sop_uid, frame))
    }
}

/// VOI transform of a state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PrVoi {
    Window(VoiWindow),
    /// A VOI LUT table approximated by a linear window.
    Table(VoiWindow),
}

impl PrVoi {
    /// The window to apply.
    pub fn window(&self) -> VoiWindow {
        match self {
            PrVoi::Window(w) | PrVoi::Table(w) => *w,
        }
    }
}

/// Presentation LUT Shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LutShape {
    Identity,
    Inverse,
}

/// Rectangle in the continuous image frame (0,0 = corner of the first pixel).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelRect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

/// Shutter presentation value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShutterColor {
    Grey(u16),
    /// Encoded CIELab (L*, a*, b*).
    Lab([u16; 3]),
}

impl Default for ShutterColor {
    fn default() -> Self {
        ShutterColor::Grey(0)
    }
}

/// Display shutter, in the continuous image frame.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shutter {
    pub rectangle: Option<PixelRect>,
    /// Centre (x, y) and radius.
    pub circle: Option<((f64, f64), f64)>,
    pub polygon: Option<Vec<(f64, f64)>>,
    /// Overlay group (`60xx`) of a bitmap shutter.
    pub bitmap_group: Option<u16>,
    pub color: ShutterColor,
}

impl Shutter {
    /// Whether no shutter shape is defined.
    pub fn is_empty(&self) -> bool {
        self.rectangle.is_none()
            && self.circle.is_none()
            && self.polygon.is_none()
            && self.bitmap_group.is_none()
    }
}

/// Presentation Size Mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeMode {
    ScaleToFit,
    TrueSize { spacing_mm: (f64, f64) },
    Magnify(f64),
}

/// Displayed area, corners as (column, row), 1-based.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayedArea {
    pub top_left: (i32, i32),
    pub bottom_right: (i32, i32),
    pub size_mode: SizeMode,
    /// Vertical / horizontal pixel size.
    pub pixel_aspect: Option<f64>,
}

/// Spatial transformation: clockwise rotation, then horizontal flip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Spatial {
    /// 0, 90, 180 or 270.
    pub rotation: u16,
    pub flip: bool,
}

/// Something in the state that is approximated or ignored.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    ApproximatedVoiTable,
    ApproximatedPresentationLut,
    ApproximatedModalityLut,
    CompoundGraphics(usize),
    MatrixUnits(usize),
    ImageOverlays(Vec<u16>),
    XaMaskIgnored,
    IccProfileIgnored,
    Malformed(String),
    PaletteIgnored,
    /// The window is given on the state's Modality LUT, whose relation to the
    /// image's is not increasing: applied as given, on the image's values.
    WindowNotRescaled,
    /// The first value a LUT maps is encoded unsigned (US) above 32767: it
    /// may mean a negative value; read as unsigned.
    AmbiguousLutStart,
}

/// Graphic layer of a state; colours are sRGB.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphicLayer {
    pub name: String,
    pub order: i32,
    pub description: String,
    /// Recommended display colour (CIELab, else grey).
    pub colour: Option<[u8; 3]>,
}

/// Units of graphic coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Units {
    /// Continuous image frame, as (column, row).
    Pixel,
    /// Fraction (0..1) of the displayed area.
    Display,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphicKind {
    Point,
    Polyline,
    Interpolated,
    Circle,
    Ellipse,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineStyle {
    pub colour: Option<[u8; 3]>,
    pub thickness: Option<f64>,
    pub dashed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FillStyle {
    pub colour: Option<[u8; 3]>,
    pub opacity: Option<f64>,
}

/// A graphic object; points are (column, row) as read.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphicObject {
    pub units: Units,
    pub kind: GraphicKind,
    pub points: Vec<(f64, f64)>,
    pub filled: bool,
    pub line: Option<LineStyle>,
    pub fill: Option<FillStyle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Justification {
    Left,
    Right,
    Center,
}

/// Units, top left and bottom right corners of a text box.
pub type BoundingBox = (Units, (f64, f64), (f64, f64));

/// A text object; points are (column, row) as read.
#[derive(Debug, Clone, PartialEq)]
pub struct TextObject {
    pub text: String,
    /// Units, top left, bottom right.
    pub bounding_box: Option<BoundingBox>,
    pub justification: Justification,
    /// Units, point, visible.
    pub anchor: Option<(Units, (f64, f64), bool)>,
    pub colour: Option<[u8; 3]>,
}

/// Graphic annotation: the objects drawn on one layer.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphicAnnotation {
    pub layer: String,
    pub graphics: Vec<GraphicObject>,
    pub texts: Vec<TextObject>,
}

/// Overlay burned in by the state.
#[derive(Debug, Clone, PartialEq)]
pub struct PrOverlay {
    /// Overlay group (`60xx`).
    pub group: u16,
    pub rows: u16,
    pub cols: u16,
    /// (row, column), 1-based.
    pub origin: (i32, i32),
    /// One byte per pixel, 0 or 1, row by row; shared, so that resolving
    /// the state for an image does not copy it.
    pub bits: Arc<[u8]>,
    pub layer: Option<String>,
    pub label: String,
}

/// Pseudo-colour palette (Palette Color Lookup Table), entries as stored (`bits` = 8 or 16).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
    pub bits: u8,
}

/// A decoded presentation state.
#[derive(Debug, Clone, PartialEq)]
pub struct PresentationState {
    pub sop_instance_uid: String,
    pub sop_class_uid: String,
    pub series_uid: String,
    pub kind: PrKind,
    pub label: String,
    pub description: String,
    pub creation_date: String,
    pub creation_time: String,
    /// Content Creator's Name, shown as `Given Family`.
    pub creator: String,
    pub instance_number: Option<i32>,
    pub references: Vec<ImageSelector>,
    pub modality_lut: Option<ModalityLut>,
    pub voi: Vec<Scoped<PrVoi>>,
    pub presentation_lut: LutShape,
    pub shutter: Shutter,
    pub displayed_areas: Vec<Scoped<DisplayedArea>>,
    pub spatial: Spatial,
    pub layers: Vec<GraphicLayer>,
    pub annotations: Vec<Scoped<GraphicAnnotation>>,
    /// Every overlay of the state, displayed (with an activation layer) or
    /// not (a bitmap shutter's, say).
    pub overlays: Vec<PrOverlay>,
    pub palette: Option<Arc<Palette>>,
    pub notices: Vec<Notice>,
}
