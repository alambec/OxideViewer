//! 3D volume rendering (VRT) of CT series: half floats, transfer functions and presets, camera
//! (orthographic, or in perspective from a beam's source), functional overlay (the PET of the CT,
//! or its dose in isosurfaces), grids and coverage of the surfaces' masks, surfaces (segments and
//! RT structures of the CT), lines of the beams of an RT Plan, reference ray caster (composite,
//! MIP / MinIP, DRR) and picking.

pub mod beams;
pub mod camera;
pub mod half;
pub mod intensity;
pub mod mask;
pub mod overlay;
pub mod raycast;
pub mod surface;
pub mod transfer;

pub use camera::{
    BEV_FIELD_MARGIN, BEV_MIN_HALF_MM, Camera3D, NEAR_MM, Ray, View, bev_half_mm, envelope_half_mm,
    fit_scale, ion_beam_eye, ion_bev_half_mm, orientation_labels, project_spots,
};
pub use half::{f16_bits_to_f32, f32_to_f16_bits, slab_f16};
pub use intensity::{
    REFERENCE_SAMPLES, reference_intensity, reference_of_sample, sample_step, value_bound,
};
pub use overlay::{
    ISOSURFACE_ALPHA, IsoLevel, MAX_ISOSURFACES, OVERLAY_DENSITY, Overlay, OverlayParams,
    OverlayRender,
};
pub use raycast::{
    CropBox, LUT_SIZE, MAX_STEPS, RenderParams, pick, pick_fused, pick_scene, pixel_hash, raycast,
    raycast_fused, raycast_pixel, raycast_pixel_fused, raycast_pixel_scene, raycast_scene,
};
pub use surface::{
    BINARY_ISO, DEFAULT_SURFACE_OPACITY, EXTERNAL_OPACITY_FACTOR, Hit, MaskVolume, SURFACE_SHADING,
    Scene, ScenePick, SurfaceObject, Surfaces,
};
pub use transfer::{
    Lut, Modality3d, Mode, Preset, Shading, TfPoint, TransferFunction, bake_lut, corrected_alpha,
    default_preset, drr_weight, lut_sample, preset, preset_modality, presets, presets_for,
};

/// Largest volume (in voxels) the 3D view holds: 256 MiB of `f32` on the CPU, 128 MiB of `f16`
/// on the GPU.
pub const VRT_BUDGET_VOXELS: u64 = 64 << 20;
