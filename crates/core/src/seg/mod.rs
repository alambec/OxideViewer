//! Segmentations: labelmaps aligned on an image stack, painting tools,
//! undo history and DICOM SEG encoding/decoding.

pub mod color;
pub mod compare;
pub mod decode;
pub mod derive;
pub mod encode;
pub mod history;
pub mod interpolate;
pub mod layers;
pub mod metrics;
pub mod model;
pub mod morph;
pub mod oblique;
pub mod paint;
pub mod project;
pub mod reference;

pub use color::{dicom_lab_to_srgb, srgb_to_dicom_lab};
pub use compare::{CompareJob, SegmentDelta, Volume, voxel_volumes};
pub use decode::{
    DecodedSeg, SegGrid, SegMetadata, decode_seg, decode_seg_layers, decode_seg_layers_on,
    referenced_series_uid, seg_reference,
};
pub use derive::{
    ChangeTracker, Derivation, DeriveJob, DeriveRequest, DerivedLayer, DerivedSegment,
    export_segments,
};
pub use encode::{
    EncodedSeg, SegError, SegExportOptions, SourceSegRef, dicom_segment_number, encode_seg,
    encode_seg_layers,
};
pub use history::{EditParts, History, MultiSliceEdit, VoxelChange};
pub use interpolate::{
    InterpolationAxis, choose_axis, gaps_along, interpolate_along, interpolate_segment,
    interpolated_planes, interpolated_slices, interpolation_gaps, occupied_planes,
    slices_changed_by,
};
pub use model::{
    AlgorithmType, Code, FULL_FRACTION, FractionalType, HALF_FRACTION, Labelmap, SegLayer,
    SegLayerRef, Segment, SegmentationType, Tracking, next_stamp,
};
pub use morph::{
    BoxLabels, GridSpacing, HoleMode, MorphError, MorphOp, MorphOutcome, MorphRules, MorphSummary,
    VoxelBox,
};
pub use oblique::{ObliqueInterpolation, plan_oblique_interpolation};
pub use paint::{PaintContext, PaintMode, ThresholdRange};
pub use reference::{SegReference, SourceMatch};
