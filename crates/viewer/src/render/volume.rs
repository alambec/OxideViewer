//! WebGL2 ray caster of the 3D view (one per 3D cell, on its own canvas and
//! context): the volume in a `R16F` 3D texture uploaded in slabs of at most
//! `UPLOAD_SLAB_BYTES` (one per `upload_step`, one per animation frame), the
//! baked transfer function in a `RGBA32F` 64 × 64 texture, and one
//! full-screen fragment shader that mirrors the CPU oracle
//! `oxideviewer_core::vrt::raycast` (`volume_shaders`). During an
//! interaction, the image is cast at half resolution into a `RGBA8` target
//! and enlarged into the canvas (`blitFramebuffer`, `LINEAR`). No WebGL
//! extension is needed.
//!
//! A functional overlay (the PET of the CT, spec « vrt-tep-ct » §4, or its
//! dose) has a second `R16F` 3D texture (unit 2: its values divided by its
//! scale, the volume reduced by blocks if needed, uploaded slab by slab after
//! the CT) and a `RGBA8` 256 × 1 colour table (unit 3, `texelFetch`); empty
//! 1 × 1 × 1 / 1 × 1 textures stand on those units without one. The
//! surfaces of the CT's segments and structures (spec « vrt-rt-seg-dose »
//! §6) are coverage masks: at most four `RGBA8` 3D textures (units 5 to 8,
//! one grid each, uploaded slab by slab after the overlay), an empty
//! 1 × 1 × 1 texture on a unit without one.
//!
//! The pure helpers (`world_to_tex`, `voxel_lps`, `crop_tex`,
//! `upload_chunks`, `chunk_f16`, `lut_texels`, `shader_pixel`,
//! `overlay_world_to_tex`, `overlay_voxel_lps`, `chunk_f16_overlay`,
//! `overlay_texture_dims`, `overlay_uniforms`, `overlay_level_uniforms`,
//! `shell_level_quads`,
//! `mask_world_to_tex`, `mask_voxel_lps`, `mask_texture_dims`,
//! `mask_slice_chunks`, `mask_chunk_texels`, `surface_uniforms`,
//! `camera_uniforms`) give the shader its uniforms and data; they are tested
//! natively against the oracle's own geometry.

use std::borrow::{Borrow, Cow};
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

use oxideviewer_core::geometry::Vec3;
use oxideviewer_core::image::VoiFunction;
use oxideviewer_core::volume::Volume;
use oxideviewer_core::vrt::mask::{
    MASK_BUDGET_TEXELS, MASK_CHANNELS, MASK_TEXTURES, MAX_SURFACES, MaskGrid,
};
use oxideviewer_core::vrt::{
    Camera3D, CropBox, Lut, MAX_ISOSURFACES, MaskVolume, Mode, OverlayParams, OverlayRender,
    RenderParams, SurfaceObject, VRT_BUDGET_VOXELS, f32_to_f16_bits, slab_f16,
};
use web_sys::{
    HtmlCanvasElement, WebGl2RenderingContext as Gl, WebGlBuffer, WebGlFramebuffer, WebGlProgram,
    WebGlTexture, WebGlUniformLocation, WebGlVertexArrayObject,
};

use super::volume_shaders::{VOLUME_FRAGMENT, VOLUME_VERTEX};
use super::{link_program, release_context, webgl2_context};
use crate::i18n::tr;
use crate::vrt::{DEFAULT_MAX_TEXTURE_SIZE, OVERLAY_3D_BUDGET_VOXELS, set_max_texture_size};

/// Largest slab uploaded at once (one `texSubImage3D` per `upload_step`):
/// its f16 conversion and copies stay under the 50 ms of a long task in a
/// release build (8 MiB took 96–144 ms, task 10 of the VRT plan).
pub const UPLOAD_SLAB_BYTES: u64 = 2 << 20;
/// Largest volume texture: the 3D budget in half floats (128 MiB).
pub const TEXTURE_BUDGET_BYTES: u64 = VRT_BUDGET_VOXELS * 2;
/// Entries per row of the LUT texture (Ruling R9): 4096 entries make 64 × 64
/// texels, within the 2048 texels every WebGL2 context offers.
pub const LUT_WIDTH: usize = 64;
/// Largest overlay (PET or dose) texture: its 3D budget in half floats (64 MiB).
pub const OVERLAY_TEXTURE_BUDGET_BYTES: u64 = OVERLAY_3D_BUDGET_VOXELS * 2;
/// Bytes of the overlay's colour table: 256 RGBA entries
/// (`OverlayParams::lut`), the `RGBA8` 256 × 1 texture of `u_overlay_lut`.
pub const OVERLAY_LUT_BYTES: usize = 256 * 4;
/// Texture units of the overlay volume (`u_overlay`) and of its colour
/// table (`u_overlay_lut`); units 0 and 1 hold the CT and its LUT.
const OVERLAY_UNIT: u32 = 2;
const OVERLAY_LUT_UNIT: u32 = 3;
/// A unit the program does not sample (where the half-resolution target is
/// created).
const SPARE_UNIT: u32 = 4;
/// Texture unit of mask texture 0 (`u_mask0`); `u_mask1` … `u_mask3` on the
/// next ones (units 5 to 8).
const MASK_UNIT: u32 = 5;
/// Bytes of a mask texel: four 8-bit coverage channels (`RGBA8`).
const MASK_TEXEL_BYTES: u64 = MASK_CHANNELS as u64;
/// Largest set of mask textures: the masks' budget of texels in `RGBA8`
/// (64 MiB).
pub const MASK_TEXTURE_BUDGET_BYTES: u64 = MASK_BUDGET_TEXELS * MASK_TEXEL_BYTES;
/// Crossings a ray composites between two samples (step 4 ter): every
/// object and every shell.
#[cfg(test)]
const MAX_CROSSINGS: usize = MAX_SURFACES + MAX_ISOSURFACES;

/// How far the upload of the volume texture went, in slabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UploadProgress {
    pub done: usize,
    pub total: usize,
}

/// A slab of the volume uploaded at once: whole slices, or rows of one
/// slice when a slice alone is over the slab size. Its voxels are
/// contiguous in `Volume::values`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadChunk {
    pub slices: Range<usize>,
    pub rows: Range<usize>,
}

/// Slabs of at most `max_bytes` covering a texture of `dims` texels
/// (columns, rows, slices) of `bytes_per_texel` bytes each (2 for the half
/// floats of the CT and of the overlay, 4 for the `RGBA8` masks) in memory
/// order: as many whole slices as fit, else rows of one slice (at least one
/// row, at least one slice).
pub fn upload_chunks(dims: [usize; 3], max_bytes: u64, bytes_per_texel: u64) -> Vec<UploadChunk> {
    let [cols, rows, slices] = dims;
    if cols == 0 || rows == 0 || slices == 0 {
        return Vec::new();
    }
    let row_bytes = (cols as u64).saturating_mul(bytes_per_texel.max(1));
    let slice_bytes = row_bytes.saturating_mul(rows as u64);
    let mut chunks = Vec::new();
    if slice_bytes <= max_bytes {
        let per = usize::try_from(max_bytes / slice_bytes).map_or(slices, |n| n.max(1));
        for start in (0..slices).step_by(per) {
            chunks.push(UploadChunk {
                slices: start..(start + per).min(slices),
                rows: 0..rows,
            });
        }
    } else {
        let per = usize::try_from(max_bytes / row_bytes).map_or(rows, |n| n.max(1));
        for slice in 0..slices {
            for start in (0..rows).step_by(per) {
                chunks.push(UploadChunk {
                    slices: slice..slice + 1,
                    rows: start..(start + per).min(rows),
                });
            }
        }
    }
    chunks
}

/// Half-float values of `chunk` (`slab_f16` for whole slices).
pub fn chunk_f16(volume: &Volume, chunk: &UploadChunk) -> Vec<u16> {
    if chunk.rows == (0..volume.rows) {
        return slab_f16(volume, chunk.slices.clone());
    }
    let start = (chunk.slices.start * volume.rows + chunk.rows.start) * volume.cols;
    let end = start + chunk.rows.len() * volume.cols;
    volume
        .values()
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .map(|&v| f32_to_f16_bits(v))
        .collect()
}

/// Dimensions (columns, rows, slices) of the texture of `volume`, if every
/// side is within `max_side` and the texture within `TEXTURE_BUDGET_BYTES`.
pub fn texture_dims(volume: &Volume, max_side: usize) -> Option<[usize; 3]> {
    dims_within(
        [volume.cols, volume.rows, volume.slices],
        max_side,
        TEXTURE_BUDGET_BYTES,
    )
}

/// `dims` if every side is within `max_side` and their half floats within
/// `budget_bytes` (sizes in `u64`, checked).
fn dims_within(dims: [usize; 3], max_side: usize, budget_bytes: u64) -> Option<[usize; 3]> {
    texels_within(dims, max_side, budget_bytes, 2)
}

/// `dims` if every side is within `max_side` and their texels of
/// `bytes_per_texel` bytes within `budget_bytes` (sizes in `u64`, checked).
fn texels_within(
    dims: [usize; 3],
    max_side: usize,
    budget_bytes: u64,
    bytes_per_texel: u64,
) -> Option<[usize; 3]> {
    let bytes = dims
        .iter()
        .try_fold(bytes_per_texel, |acc, &n| acc.checked_mul(n as u64))?;
    let sides = dims
        .iter()
        .all(|&n| n > 0 && n <= max_side && i32::try_from(n).is_ok());
    (sides && bytes <= budget_bytes).then_some(dims)
}

/// Column, row and slice axes, their spacings and voxel counts, and the
/// outer corner of voxel 0 (`raycast::VolumeBox`).
fn volume_axes(volume: &Volume) -> ([Vec3; 3], [f64; 3], [usize; 3], Vec3) {
    let axes = [volume.row_cosines, volume.col_cosines, volume.normal];
    let spacing = [volume.col_spacing, volume.row_spacing, volume.slice_spacing];
    let n = [volume.cols, volume.rows, volume.slices];
    let corner = (0..3).fold(volume.origin, |c, i| c - axes[i].scale(spacing[i] / 2.0));
    (axes, spacing, n, corner)
}

fn coordinates(v: Vec3) -> [f64; 3] {
    [v.x, v.y, v.z]
}

/// `u_world_to_tex` (column-major `mat4`): patient point → texture
/// coordinates, `((p − corner) · axis i) / (n_i × spacing_i)` = the
/// oracle's `(world_to_voxel(p)_i + 0.5) / n_i`.
pub fn world_to_tex(volume: &Volume) -> [f32; 16] {
    let (axes, spacing, n, corner) = volume_axes(volume);
    tex_matrix(axes, spacing, n, corner)
}

/// The patient → texture coordinates matrix of a grid of `n` voxels of
/// `spacing` mm along `axes`, from the outer corner of its voxel 0.
fn tex_matrix(axes: [Vec3; 3], spacing: [f64; 3], n: [usize; 3], corner: Vec3) -> [f32; 16] {
    let mut m = [0.0f32; 16];
    for i in 0..3 {
        let per_mm = 1.0 / (n[i] as f64 * spacing[i]);
        for (column, a) in coordinates(axes[i]).into_iter().enumerate() {
            m[column * 4 + i] = (a * per_mm) as f32;
        }
        m[12 + i] = (-corner.dot(axes[i]) * per_mm) as f32;
    }
    m[15] = 1.0;
    m
}

/// `u_voxel_lps` (column-major `mat3`): column i = axis i / (2 × spacing i),
/// so that the centred differences one voxel apart along the three axes
/// give the patient gradient in HU/mm, as `raycast::shade` sums them.
pub fn voxel_lps(volume: &Volume) -> [f32; 9] {
    let (axes, spacing, _, _) = volume_axes(volume);
    lps_matrix(axes, spacing, 1.0)
}

/// The column-major `mat3` whose column i is axis i × `scale` / (2 ×
/// spacing i): centred differences one voxel apart along the axes of a grid
/// of `spacing` mm, times `scale`, into a patient gradient per mm.
fn lps_matrix(axes: [Vec3; 3], spacing: [f64; 3], scale: f64) -> [f32; 9] {
    let mut m = [0.0f32; 9];
    for i in 0..3 {
        for (k, a) in coordinates(axes[i]).into_iter().enumerate() {
            m[i * 3 + k] = (a * scale / (2.0 * spacing[i])) as f32;
        }
    }
    m
}

/// `u_box_min` / `u_box_max`: the crop box clamped to the voxels' footprint
/// (`raycast::VolumeBox`), in texture coordinates; `None` when it holds
/// nothing (or a NaN bound), where every ray of the oracle misses.
pub fn crop_tex(volume: &Volume, crop: &CropBox) -> Option<([f32; 3], [f32; 3])> {
    let extent = CropBox::full(volume).max;
    let lo: [f64; 3] = std::array::from_fn(|i| crop.min[i].clamp(0.0, extent[i]));
    let hi: [f64; 3] = std::array::from_fn(|i| crop.max[i].clamp(0.0, extent[i]));
    if (0..3).any(|i| lo[i].partial_cmp(&hi[i]) != Some(std::cmp::Ordering::Less)) {
        return None;
    }
    Some((
        std::array::from_fn(|i| (lo[i] / extent[i]) as f32),
        std::array::from_fn(|i| (hi[i] / extent[i]) as f32),
    ))
}

/// Texels of the LUT texture, `LUT_WIDTH` entries a row (entry i at texel
/// `(i % 64, i / 64)`, the shader's `lut_entry`), padded with zeros; with the
/// number of entries and rows. An empty LUT is one transparent entry (the
/// oracle's `lut_sample` gives zeros).
pub fn lut_texels(lut: &Lut) -> (Vec<f32>, usize, usize) {
    let entries = (lut.rgba.len() / 4).max(1);
    let rows = entries.div_ceil(LUT_WIDTH);
    let mut texels = vec![0.0f32; rows * LUT_WIDTH * 4];
    let used = (lut.rgba.len() / 4) * 4;
    texels[..used].copy_from_slice(&lut.rgba[..used]);
    (texels, entries, rows)
}

/// The scale an overlay texture's values are divided by: `scale` when it is
/// a positive number (`PetVolume::texture_scale()`,
/// `DoseVolume::texture_scale()`), else 1.
fn overlay_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Dimensions (columns, rows, slices) of an overlay texture of `dims`
/// voxels (its reduced grid), if every side is within `max_side` and the
/// texture within `OVERLAY_TEXTURE_BUDGET_BYTES` (`texture_dims` of the
/// overlay, Ruling R8).
pub fn overlay_texture_dims(dims: [usize; 3], max_side: usize) -> Option<[usize; 3]> {
    dims_within(dims, max_side, OVERLAY_TEXTURE_BUDGET_BYTES)
}

/// `u_overlay_world_to_tex` (column-major `mat4`): patient point → texture
/// coordinates of the overlay texture, the grid of `volume` reduced by
/// `factors` (`Volume::reduced_grid`): `world_to_tex` of that grid, so that
/// the footprint of its voxels is the unit cube (the oracle's indices in
/// `[−0.5, n − 0.5]` without a reduction). `None` for a zero factor or an
/// overflowing size.
pub fn overlay_world_to_tex(volume: &Volume, factors: [u32; 3]) -> Option<[f32; 16]> {
    let grid = volume.reduced_grid(factors)?;
    let axes = [volume.row_cosines, volume.col_cosines, volume.normal];
    let corner = (0..3).fold(grid.origin, |c, i| c - axes[i].scale(grid.spacing[i] / 2.0));
    Some(tex_matrix(axes, grid.spacing, grid.dims, corner))
}

/// `u_overlay_voxel_lps` (column-major `mat3`): column i = axis i × `scale`
/// / (2 × spacing i) of the grid of `volume` reduced by `factors`, so that
/// the centred differences one texel apart of its texture (values divided
/// by `scale`, `chunk_f16_overlay`) give the patient gradient in modality
/// values per mm, as `raycast::OverlayBox::shell_light` sums them (the
/// shading of a dose's shells). `None` for a zero factor or an overflowing
/// size.
pub fn overlay_voxel_lps(volume: &Volume, factors: [u32; 3], scale: f32) -> Option<[f32; 9]> {
    let grid = volume.reduced_grid(factors)?;
    let axes = [volume.row_cosines, volume.col_cosines, volume.normal];
    Some(lps_matrix(
        axes,
        grid.spacing,
        f64::from(overlay_scale(scale)),
    ))
}

/// Half floats of `chunk` (whole slices or rows of one, in reduced voxels)
/// of the overlay texture of `volume` reduced by `factors`: the block means
/// of `Volume::reduced_slices` (the voxels themselves without a reduction)
/// divided by `scale` (`v / texture_scale`, so that no activity saturates
/// the `R16F` texels at 65 504; 1 for a scale that is not a positive
/// number). Rows of one reduced slice reduce that whole slice: they only
/// occur for a reduced slice over `UPLOAD_SLAB_BYTES`, beyond any PET.
pub fn chunk_f16_overlay(
    volume: &Volume,
    factors: [u32; 3],
    chunk: &UploadChunk,
    scale: f32,
) -> Vec<u16> {
    let scale = overlay_scale(scale);
    let slices: Cow<[f32]> = if factors == [1, 1, 1] {
        let plane = volume.cols * volume.rows;
        let range = chunk.slices.start * plane..chunk.slices.end * plane;
        Cow::Borrowed(volume.values().get(range).unwrap_or_default())
    } else {
        Cow::Owned(volume.reduced_slices(factors, chunk.slices.clone()))
    };
    let Some(grid) = volume.reduced_grid(factors) else {
        return Vec::new();
    };
    let [cols, rows, _] = grid.dims;
    let values = if chunk.rows == (0..rows) {
        &slices[..]
    } else {
        slices
            .get(chunk.rows.start * cols..chunk.rows.end * cols)
            .unwrap_or_default()
    };
    values.iter().map(|&v| f32_to_f16_bits(v / scale)).collect()
}

/// The overlay's uniforms for one image, beside its texture and matrix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayUniforms {
    /// `u_overlay_render` (`render_code`).
    pub render: i32,
    /// `u_overlay_window`: `OverlayParams::{lower, upper}` / scale.
    pub window: [f32; 2],
    /// `u_overlay_threshold`: `OverlayParams::threshold` / scale.
    pub threshold: f32,
    /// `u_overlay_opacity`: `OverlayParams::opacity` clamped to 0–1 as the
    /// oracle uses it (0 for NaN).
    pub opacity: f32,
    /// `u_overlay_density`.
    pub density: f32,
}

/// The uniforms of `params` for a texture holding the overlay's values
/// divided by `scale` (`chunk_f16_overlay`): the window and the threshold
/// divided by it on the CPU, so that the shader compares texels with them.
pub fn overlay_uniforms(params: &OverlayParams, scale: f32) -> OverlayUniforms {
    let scale = f64::from(overlay_scale(scale));
    let opacity = if params.opacity.is_nan() {
        0.0
    } else {
        params.opacity.clamp(0.0, 1.0)
    };
    OverlayUniforms {
        render: render_code(Some(params.render)),
        window: [(params.lower / scale) as f32, (params.upper / scale) as f32],
        threshold: (params.threshold / scale) as f32,
        opacity: opacity as f32,
        density: params.density,
    }
}

/// `u_overlay_levels`, `u_overlay_level_count` and `u_overlay_shell_alpha`
/// of `params` for a texture holding the overlay's values divided by `scale`
/// (`chunk_f16_overlay`): the shells the oracle draws
/// (`OverlayParams::shell_levels`: none unless « Isosurfaces » with an
/// opacity above 0; finite levels, from the highest, at most
/// `MAX_ISOSURFACES`), each a `vec4` of its level divided by `scale` (on the
/// CPU, so that the shader compares texels with it) and its colour (0–1);
/// their number; their opacity per traversal (`OverlayParams::shell_alpha`).
pub fn overlay_level_uniforms(params: &OverlayParams, scale: f32) -> ([f32; 32], i32, f32) {
    let scale = f64::from(overlay_scale(scale));
    let shells = params.shell_levels();
    let mut levels = [0.0f32; 4 * MAX_ISOSURFACES];
    let mut count = 0;
    for (slot, level) in levels.as_chunks_mut::<4>().0.iter_mut().zip(&shells) {
        let [r, g, b] = level.rgb.map(|c| f32::from(c) / 255.0);
        slot.copy_from_slice(&[(level.value / scale) as f32, r, g, b]);
        count += 1;
    }
    (levels, count, params.shell_alpha())
}

/// The shader's stand-in for +∞ (`HUGE`): above every finite texel of the
/// overlay's `R16F` texture.
pub const SHADER_HUGE: f32 = 3.0e38;

/// `u_overlay_shell_levels[2]`: the levels of the `count` first shells of
/// `levels` (`overlay_level_uniforms`), four a `vec4`, `SHADER_HUGE` past
/// them. The shader tests the levels four at a time against them before the
/// levels one by one (step 4 ter).
pub fn shell_level_quads(
    levels: &[f32; 4 * MAX_ISOSURFACES],
    count: i32,
) -> [f32; MAX_ISOSURFACES] {
    std::array::from_fn(|l| {
        if (l as i32) < count {
            levels[4 * l]
        } else {
            SHADER_HUGE
        }
    })
}

/// `u_overlay_render`: 0 without an overlay (the CT alone), 1 « MIP »,
/// 2 « Volume », 3 « Isosurfaces » (the dose's shells).
fn render_code(render: Option<OverlayRender>) -> i32 {
    match render {
        None => 0,
        Some(OverlayRender::Mip) => 1,
        Some(OverlayRender::Volume) => 2,
        Some(OverlayRender::Isosurfaces) => 3,
    }
}

/// `u_mask_world_to_tex[i]` (column-major `mat4`): patient point → texture
/// coordinates of the mask texture of `grid`, `(world_to_index(p) + ½) / n`
/// per axis (`MaskGrid::world_to_index`: the oracle's continuous mask
/// indices), so that the footprint of its texels (indices in
/// `[−0.5, n − 0.5]`) is the unit cube and the hardware `LINEAR` +
/// `CLAMP_TO_EDGE` filter is `MaskVolume::sample` within it.
pub fn mask_world_to_tex(grid: &MaskGrid) -> [f32; 16] {
    let corner = (0..3).fold(grid.origin, |c, i| {
        c - grid.axes[i].scale(grid.spacing[i] / 2.0)
    });
    tex_matrix(grid.axes, grid.spacing, grid.dims, corner)
}

/// `u_mask_voxel_lps[i]` (column-major `mat3`): column i = axis i / (2 ×
/// spacing i) of `grid`, so that the centred differences one mask texel
/// apart give the coverage's patient gradient per mm, as
/// `MaskVolume::gradient` sums them.
pub fn mask_voxel_lps(grid: &MaskGrid) -> [f32; 9] {
    lps_matrix(grid.axes, grid.spacing, 1.0)
}

/// Dimensions of the mask textures of `grids`, if there are at most
/// `MASK_TEXTURES`, every side is within `max_side` and all their `RGBA8`
/// texels together within `MASK_TEXTURE_BUDGET_BYTES` (sizes in `u64`,
/// checked).
pub fn mask_texture_dims(grids: &[MaskGrid], max_side: usize) -> Option<Vec<[usize; 3]>> {
    if grids.len() > MASK_TEXTURES {
        return None;
    }
    let mut bytes = 0u64;
    let mut dims = Vec::with_capacity(grids.len());
    for grid in grids {
        let d = texels_within(
            grid.dims,
            max_side,
            MASK_TEXTURE_BUDGET_BYTES,
            MASK_TEXEL_BYTES,
        )?;
        let texels = d
            .iter()
            .try_fold(1u64, |acc, &n| acc.checked_mul(n as u64))?;
        bytes = bytes.checked_add(texels.checked_mul(MASK_TEXEL_BYTES)?)?;
        dims.push(d);
    }
    (bytes <= MASK_TEXTURE_BUDGET_BYTES).then_some(dims)
}

/// The slabs (`upload_chunks` of `RGBA8` texels, ≤ `UPLOAD_SLAB_BYTES`)
/// of slices `slices` of a mask texture of `dims` texels, clamped to its
/// slices: all of them for `0..dims[2]`, those a stroke changed otherwise.
pub fn mask_slice_chunks(dims: [usize; 3], slices: Range<usize>) -> Vec<UploadChunk> {
    let end = slices.end.min(dims[2]);
    let start = slices.start.min(end);
    upload_chunks(
        [dims[0], dims[1], end - start],
        UPLOAD_SLAB_BYTES,
        MASK_TEXEL_BYTES,
    )
    .into_iter()
    .map(|c| UploadChunk {
        slices: c.slices.start + start..c.slices.end + start,
        rows: c.rows,
    })
    .collect()
}

/// The `RGBA8` bytes of slice `k` of `mask` (rows, then columns, four
/// channels a texel); empty beyond its slices or its texels. The one place
/// the renderer reads mask texels: nothing else assumes how `MaskVolume`
/// stores them.
fn mask_slice_bytes(mask: &MaskVolume, k: usize) -> &[u8] {
    let [cols, rows, slices] = mask.grid.dims;
    let plane = cols
        .checked_mul(rows)
        .and_then(|n| n.checked_mul(MASK_CHANNELS));
    let bytes = mask.slice_texels(k);
    if k < slices && plane == Some(bytes.len()) {
        bytes
    } else {
        &[]
    }
}

/// A mask of `grid` holding `texels` (`RGBA8`, columns, then rows, then
/// slices): the one place the viewer builds a `MaskVolume` from its texels
/// (the debug scene of the 3D cell, the tests).
pub(crate) fn mask_from_texels(grid: MaskGrid, texels: &[u8]) -> MaskVolume {
    MaskVolume::from_texels(grid, texels)
}

/// Whether `a` and `b` share their texels (the same buffers, slice by slice
/// through `mask_slice_bytes`): the very masks, not equal copies.
fn same_texels(a: &MaskVolume, b: &MaskVolume) -> bool {
    a.grid == b.grid
        && (0..a.grid.dims[2]).all(|k| std::ptr::eq(mask_slice_bytes(a, k), mask_slice_bytes(b, k)))
}

/// The bytes of `chunk` of `mask` in upload order, slice by slice
/// (`mask_slice_bytes`): each of its whole slices, or its rows of its one
/// slice; a part is short (empty) beyond the texels.
pub fn mask_chunk_parts<'a>(mask: &'a MaskVolume, chunk: &UploadChunk) -> Vec<&'a [u8]> {
    let [cols, rows, _] = mask.grid.dims;
    let row = cols * MASK_CHANNELS;
    chunk
        .slices
        .clone()
        .map(|k| {
            let slice = mask_slice_bytes(mask, k);
            if chunk.rows == (0..rows) {
                slice
            } else {
                slice
                    .get(chunk.rows.start * row..chunk.rows.end * row)
                    .unwrap_or_default()
            }
        })
        .collect()
}

/// Whether `mask` holds every texel of its grid (none empty), slice by
/// slice (`MaskVolume::holds_grid` of the oracle).
fn holds_grid(mask: &MaskVolume) -> bool {
    let [cols, rows, slices] = mask.grid.dims;
    let plane = cols
        .checked_mul(rows)
        .and_then(|n| n.checked_mul(MASK_CHANNELS));
    match plane {
        Some(plane) if plane > 0 && slices > 0 => {
            (0..slices).all(|k| mask_slice_bytes(mask, k).len() == plane)
        }
        _ => false,
    }
}

/// The surfaces' uniforms for one image, beside the mask textures.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceUniforms {
    /// The grids of the masks the objects lie on: drawn only by a renderer
    /// whose textures hold these very grids (`VolumeRenderer::set_masks`).
    pub grids: Vec<MaskGrid>,
    /// The textures read, bound on `u_mask0` … in this order: indices in
    /// `grids` of those holding a shown object, in the order of their first
    /// object (the oracle's `SurfaceBox::new`); `u_mask_count` is their
    /// number.
    pub textures: Vec<usize>,
    /// `u_mask_world_to_tex[4]` (`mask_world_to_tex` of each texture read).
    pub world_to_tex: [f32; 16 * MASK_TEXTURES],
    /// `u_mask_voxel_lps[4]` (`mask_voxel_lps` of each texture read).
    pub voxel_lps: [f32; 9 * MASK_TEXTURES],
    /// `u_object_count`: the objects shown (0: every « ter » block of the
    /// surfaces skipped).
    pub object_count: usize,
    /// `u_object[16]`: colour (0–1) and opacity per traversal of each.
    pub objects: [f32; 4 * MAX_SURFACES],
    /// `u_object_iso[16]`: iso-level and texture read × 4 + channel.
    pub object_iso: [f32; 2 * MAX_SURFACES],
    /// `u_channel_iso_min[4]` and `u_channel_iso_max[4]`: for each texture
    /// read and channel (texture read × 4 + channel), the lowest and the
    /// highest iso-level of its objects, `NO_ISO` on both for a channel
    /// without one. The shader tests the four channels of a texture at once
    /// against them before the objects one by one (step 4 ter).
    pub iso_min: [f32; MASK_CHANNELS * MASK_TEXTURES],
    pub iso_max: [f32; MASK_CHANNELS * MASK_TEXTURES],
}

/// The iso-levels (`u_channel_iso_min`, `u_channel_iso_max`) of a channel
/// without an object: above any coverage (0–1), never crossed.
pub const NO_ISO: f32 = 2.0;

/// The uniforms of `objects` on masks of `grids` (`SurfaceObject::texture`
/// indexes them): the objects the oracle shows (`SurfaceBox::new`: opacity
/// above 0, iso-level in `]0, 1]`, a channel 0–3 of a grid of texels and of
/// finite positive spacings), in their order, at most `MAX_SURFACES`, their
/// opacity clamped to 1; the others are absent, exactly as if not given.
pub fn surface_uniforms(objects: &[SurfaceObject], grids: &[MaskGrid]) -> SurfaceUniforms {
    let mut u = SurfaceUniforms {
        grids: grids.to_vec(),
        textures: Vec::new(),
        world_to_tex: [0.0; 16 * MASK_TEXTURES],
        voxel_lps: [0.0; 9 * MASK_TEXTURES],
        object_count: 0,
        objects: [0.0; 4 * MAX_SURFACES],
        object_iso: [0.0; 2 * MAX_SURFACES],
        iso_min: [NO_ISO; MASK_CHANNELS * MASK_TEXTURES],
        iso_max: [NO_ISO; MASK_CHANNELS * MASK_TEXTURES],
    };
    for object in objects {
        if u.object_count == MAX_SURFACES {
            break;
        }
        let Some(grid) = grids.get(object.texture) else {
            continue;
        };
        let usable = grid.dims.iter().all(|&n| n > 0)
            && grid.spacing.iter().all(|s| s.is_finite() && *s > 0.0);
        let iso = object.iso;
        if !(object.alpha > 0.0 && iso > 0.0 && iso <= 1.0)
            || object.channel >= MASK_CHANNELS
            || !usable
        {
            continue;
        }
        let texture = match u.textures.iter().position(|&t| t == object.texture) {
            Some(read) => read,
            None if u.textures.len() < MASK_TEXTURES => {
                let read = u.textures.len();
                u.textures.push(object.texture);
                u.world_to_tex[read * 16..][..16].copy_from_slice(&mask_world_to_tex(grid));
                u.voxel_lps[read * 9..][..9].copy_from_slice(&mask_voxel_lps(grid));
                read
            }
            None => continue,
        };
        let o = u.object_count;
        let [r, g, b] = object.rgb.map(|c| f32::from(c) / 255.0);
        u.objects[o * 4..][..4].copy_from_slice(&[r, g, b, object.alpha.min(1.0)]);
        let code = texture * MASK_CHANNELS + object.channel;
        u.object_iso[o * 2..][..2].copy_from_slice(&[iso, code as f32]);
        // The first object of its channel (iso ≤ 1 < NO_ISO), or another one.
        let first = u.iso_min[code] == NO_ISO;
        u.iso_min[code] = if first { iso } else { u.iso_min[code].min(iso) };
        u.iso_max[code] = if first { iso } else { u.iso_max[code].max(iso) };
        u.object_count += 1;
    }
    u
}

/// Size of the half-resolution target of a `size` image (rounded up).
pub fn half_size(size: (u32, u32)) -> (u32, u32) {
    (size.0.div_ceil(2), size.1.div_ceil(2))
}

/// The oracle's pixel (x, y from the top) that the fragment `frag` (x, y
/// from the bottom of its target) casts, in an image `height` pixels high:
/// at `scale` 2 (half resolution), the full-resolution pixel at the bottom
/// left of the fragment's 2 × 2 block, which is always in the image. The
/// shader's `main` computes the same.
pub fn shader_pixel(frag: (u32, u32), scale: u32, height: u32) -> (u32, u32) {
    (frag.0 * scale, height - 1 - frag.1 * scale)
}

/// The camera's uniforms (spec « vrt-rtplan » §9): `u_target`, `u_right`,
/// `u_up`, `u_toward` (`Camera3D::rotation`), `u_scale`, and for the
/// perspective ray of step 1 quater `u_perspective` (1 when the camera has
/// an eye) and `u_eye` (0 when orthographic).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraUniforms {
    pub target: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub toward: [f32; 3],
    pub scale: f32,
    pub perspective: i32,
    pub eye: [f32; 3],
}

/// The uniforms `set_uniforms` gives the shader for `camera`.
pub fn camera_uniforms(camera: &Camera3D) -> CameraUniforms {
    let f32s = |v: Vec3| [v.x as f32, v.y as f32, v.z as f32];
    let [right, up, toward] = camera.rotation;
    CameraUniforms {
        target: f32s(camera.target),
        right: f32s(right),
        up: f32s(up),
        toward: f32s(toward),
        scale: camera.scale as f32,
        perspective: i32::from(camera.eye.is_some()),
        eye: camera.eye.map_or([0.0; 3], f32s),
    }
}

fn mode_code(mode: Mode) -> i32 {
    match mode {
        Mode::Composite => 0,
        Mode::Mip => 1,
        Mode::MinIp => 2,
        Mode::Drr => 3,
    }
}

fn voi_function_code(function: VoiFunction) -> i32 {
    match function {
        VoiFunction::Linear => 0,
        VoiFunction::LinearExact => 1,
        VoiFunction::Sigmoid => 2,
    }
}

fn not_enough_memory() -> String {
    tr("mémoire graphique insuffisante").to_owned()
}

fn too_large() -> String {
    tr("volume trop grand pour la carte graphique").to_owned()
}

/// `NEAREST` and `CLAMP_TO_EDGE` on the `TEXTURE_2D` bound: a table read by
/// `texelFetch` only.
fn set_table_parameters(gl: &Gl) {
    for (parameter, value) in [
        (Gl::TEXTURE_MIN_FILTER, Gl::NEAREST),
        (Gl::TEXTURE_MAG_FILTER, Gl::NEAREST),
        (Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE),
        (Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameteri(Gl::TEXTURE_2D, parameter, value as i32);
    }
}

struct Uniforms {
    volume: Option<WebGlUniformLocation>,
    lut: Option<WebGlUniformLocation>,
    lut_range: Option<WebGlUniformLocation>,
    lut_size: Option<WebGlUniformLocation>,
    size: Option<WebGlUniformLocation>,
    target: Option<WebGlUniformLocation>,
    right: Option<WebGlUniformLocation>,
    up: Option<WebGlUniformLocation>,
    toward: Option<WebGlUniformLocation>,
    scale: Option<WebGlUniformLocation>,
    perspective: Option<WebGlUniformLocation>,
    eye: Option<WebGlUniformLocation>,
    world_to_tex: Option<WebGlUniformLocation>,
    voxel_lps: Option<WebGlUniformLocation>,
    box_min: Option<WebGlUniformLocation>,
    box_max: Option<WebGlUniformLocation>,
    step_mm: Option<WebGlUniformLocation>,
    mode: Option<WebGlUniformLocation>,
    voi: Option<WebGlUniformLocation>,
    voi_function: Option<WebGlUniformLocation>,
    shading: Option<WebGlUniformLocation>,
    shininess: Option<WebGlUniformLocation>,
    shade: Option<WebGlUniformLocation>,
    jitter: Option<WebGlUniformLocation>,
    pixel_scale: Option<WebGlUniformLocation>,
    drr_shift: Option<WebGlUniformLocation>,
    overlay: Option<WebGlUniformLocation>,
    overlay_lut: Option<WebGlUniformLocation>,
    overlay_render: Option<WebGlUniformLocation>,
    overlay_world_to_tex: Option<WebGlUniformLocation>,
    overlay_window: Option<WebGlUniformLocation>,
    overlay_threshold: Option<WebGlUniformLocation>,
    overlay_opacity: Option<WebGlUniformLocation>,
    overlay_density: Option<WebGlUniformLocation>,
    overlay_levels: Option<WebGlUniformLocation>,
    overlay_level_count: Option<WebGlUniformLocation>,
    overlay_shell_levels: Option<WebGlUniformLocation>,
    overlay_shell_alpha: Option<WebGlUniformLocation>,
    overlay_voxel_lps: Option<WebGlUniformLocation>,
    /// `u_mask0` … `u_mask3`.
    masks: [Option<WebGlUniformLocation>; MASK_TEXTURES],
    mask_count: Option<WebGlUniformLocation>,
    mask_world_to_tex: Option<WebGlUniformLocation>,
    mask_voxel_lps: Option<WebGlUniformLocation>,
    object_count: Option<WebGlUniformLocation>,
    object: Option<WebGlUniformLocation>,
    object_iso: Option<WebGlUniformLocation>,
    channel_iso_min: Option<WebGlUniformLocation>,
    channel_iso_max: Option<WebGlUniformLocation>,
}

impl Uniforms {
    fn new(gl: &Gl, program: &WebGlProgram) -> Uniforms {
        let uniform = |name: &str| gl.get_uniform_location(program, name);
        Uniforms {
            volume: uniform("u_volume"),
            lut: uniform("u_lut"),
            lut_range: uniform("u_lut_range"),
            lut_size: uniform("u_lut_size"),
            size: uniform("u_size"),
            target: uniform("u_target"),
            right: uniform("u_right"),
            up: uniform("u_up"),
            toward: uniform("u_toward"),
            scale: uniform("u_scale"),
            perspective: uniform("u_perspective"),
            eye: uniform("u_eye"),
            world_to_tex: uniform("u_world_to_tex"),
            voxel_lps: uniform("u_voxel_lps"),
            box_min: uniform("u_box_min"),
            box_max: uniform("u_box_max"),
            step_mm: uniform("u_step_mm"),
            mode: uniform("u_mode"),
            voi: uniform("u_voi"),
            voi_function: uniform("u_voi_function"),
            shading: uniform("u_shading"),
            shininess: uniform("u_shininess"),
            shade: uniform("u_shade"),
            jitter: uniform("u_jitter"),
            pixel_scale: uniform("u_pixel_scale"),
            drr_shift: uniform("u_drr_shift"),
            overlay: uniform("u_overlay"),
            overlay_lut: uniform("u_overlay_lut"),
            overlay_render: uniform("u_overlay_render"),
            overlay_world_to_tex: uniform("u_overlay_world_to_tex"),
            overlay_window: uniform("u_overlay_window"),
            overlay_threshold: uniform("u_overlay_threshold"),
            overlay_opacity: uniform("u_overlay_opacity"),
            overlay_density: uniform("u_overlay_density"),
            overlay_levels: uniform("u_overlay_levels"),
            overlay_level_count: uniform("u_overlay_level_count"),
            overlay_shell_levels: uniform("u_overlay_shell_levels"),
            overlay_shell_alpha: uniform("u_overlay_shell_alpha"),
            overlay_voxel_lps: uniform("u_overlay_voxel_lps"),
            masks: std::array::from_fn(|i| uniform(&format!("u_mask{i}"))),
            mask_count: uniform("u_mask_count"),
            mask_world_to_tex: uniform("u_mask_world_to_tex"),
            mask_voxel_lps: uniform("u_mask_voxel_lps"),
            object_count: uniform("u_object_count"),
            object: uniform("u_object"),
            object_iso: uniform("u_object_iso"),
            channel_iso_min: uniform("u_channel_iso_min"),
            channel_iso_max: uniform("u_channel_iso_max"),
        }
    }
}

/// The volume being (or once) uploaded, and its slabs.
struct Upload {
    volume: Arc<dyn Borrow<Volume>>,
    chunks: Vec<UploadChunk>,
    done: usize,
    error: Option<String>,
}

/// The overlay (the PET) being (or once) uploaded: its `R16F` texture (unit
/// 2) of the native volume reduced by `factors`, values divided by `scale`,
/// and its slabs (uploaded after the CT's).
struct OverlayUpload {
    volume: Arc<dyn Borrow<Volume>>,
    texture: WebGlTexture,
    /// What the texels are divided by (`overlay_scale`).
    scale: f32,
    factors: [u32; 3],
    /// Columns of the texture (of the reduced grid).
    cols: usize,
    /// `u_overlay_world_to_tex` of the reduced grid.
    world_to_tex: [f32; 16],
    /// `u_overlay_voxel_lps` of the reduced grid and the scale.
    voxel_lps: [f32; 9],
    chunks: Vec<UploadChunk>,
    done: usize,
    error: Option<String>,
}

/// The mask textures (units 5 to 8, one per grid) and their upload: the
/// masks whose texels are read slab by slab (`mask_chunk_parts`), the slabs
/// left in order — every slice of each texture after `set_masks`, then those
/// `update_masks` adds — and how many of the first ones are left: until
/// they are all uploaded the textures are not drawn, after that an update
/// replaces slices of complete textures (nothing flickers).
struct MaskUpload {
    masks: Vec<MaskVolume>,
    textures: Vec<WebGlTexture>,
    queue: VecDeque<(usize, UploadChunk)>,
    /// Slabs of the first upload (`set_masks`) not uploaded yet, of `total`.
    unfilled: usize,
    total: usize,
    error: Option<String>,
}

impl MaskUpload {
    /// The grids of the textures (those of `masks`).
    fn holds(&self, grids: &[MaskGrid]) -> bool {
        self.masks.len() == grids.len() && self.masks.iter().zip(grids).all(|(m, g)| m.grid == *g)
    }
}

/// A 3D texture of `dims` texels and `format` (`R16F` for the CT and the
/// overlay, `RGBA8` for the masks), created on texture `unit`
/// (`texStorage3D`, `LINEAR` and `CLAMP_TO_EDGE` on the three axes) and left
/// unbound; an allocation the GPU cannot make (`OUT_OF_MEMORY`) is « mémoire
/// graphique insuffisante ».
fn texture_3d(gl: &Gl, unit: u32, dims: [usize; 3], format: u32) -> Result<WebGlTexture, String> {
    // Errors left by earlier calls must not be read as this one's.
    for _ in 0..16 {
        if gl.get_error() == Gl::NO_ERROR {
            break;
        }
    }
    let texture = gl.create_texture().ok_or("create_texture")?;
    gl.active_texture(unit);
    gl.bind_texture(Gl::TEXTURE_3D, Some(&texture));
    let [cols, rows, slices] = dims.map(|n| n as i32);
    gl.tex_storage_3d(Gl::TEXTURE_3D, 1, format, cols, rows, slices);
    let error = gl.get_error();
    if error != Gl::NO_ERROR {
        gl.bind_texture(Gl::TEXTURE_3D, None);
        gl.delete_texture(Some(&texture));
        gl.active_texture(Gl::TEXTURE0);
        return Err(if error == Gl::OUT_OF_MEMORY {
            not_enough_memory()
        } else {
            format!("texStorage3D: 0x{error:04x}")
        });
    }
    for (parameter, value) in [
        (Gl::TEXTURE_MIN_FILTER, Gl::LINEAR),
        (Gl::TEXTURE_MAG_FILTER, Gl::LINEAR),
        (Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE),
        (Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE),
        (Gl::TEXTURE_WRAP_R, Gl::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameteri(Gl::TEXTURE_3D, parameter, value as i32);
    }
    gl.bind_texture(Gl::TEXTURE_3D, None);
    gl.active_texture(Gl::TEXTURE0);
    Ok(texture)
}

/// Uploads the half floats `data` of `chunk` into the `R16F` 3D `texture`
/// of `cols` columns, bound on texture `unit` for the copy
/// (`texSubImage3D`, `RED` / `HALF_FLOAT`); the error to report, if any.
fn upload_slab(
    gl: &Gl,
    unit: u32,
    texture: &WebGlTexture,
    cols: usize,
    chunk: &UploadChunk,
    data: &[u16],
) -> Result<(), String> {
    let array = js_sys::Uint16Array::from(data);
    upload_texels(
        gl,
        unit,
        texture,
        cols,
        chunk,
        (Gl::RED, Gl::HALF_FLOAT),
        &array,
    )
}

/// Uploads the `RGBA8` texels of `chunk` of `mask` into its 3D `texture`,
/// bound on texture `unit` for the copy (`texSubImage3D`, `RGBA` /
/// `UNSIGNED_BYTE`), slice by slice into one `Uint8Array`
/// (`mask_chunk_parts`); the error to report, if any (texels that do not
/// hold the chunk included).
fn upload_mask_slab(
    gl: &Gl,
    unit: u32,
    texture: &WebGlTexture,
    mask: &MaskVolume,
    chunk: &UploadChunk,
) -> Result<(), String> {
    let cols = mask.grid.dims[0];
    let row = cols * MASK_CHANNELS;
    let parts = mask_chunk_parts(mask, chunk);
    if parts
        .iter()
        .any(|part| part.len() != chunk.rows.len() * row)
    {
        return Err(format!("mask texels: {chunk:?}"));
    }
    let array = js_sys::Uint8Array::new_with_length((parts.len() * chunk.rows.len() * row) as u32);
    let mut offset = 0;
    for part in parts {
        let end = offset + part.len();
        array.subarray(offset as u32, end as u32).copy_from(part);
        offset = end;
    }
    upload_texels(
        gl,
        unit,
        texture,
        cols,
        chunk,
        (Gl::RGBA, Gl::UNSIGNED_BYTE),
        &array,
    )
}

/// Uploads `array` (the texels of `chunk`, in `format` / `kind`) into the
/// 3D `texture` of `cols` columns, bound on texture `unit` for the copy
/// (`texSubImage3D`, `UNPACK_ALIGNMENT` 1); the error to report, if any.
fn upload_texels(
    gl: &Gl,
    unit: u32,
    texture: &WebGlTexture,
    cols: usize,
    chunk: &UploadChunk,
    (format, kind): (u32, u32),
    array: &js_sys::Object,
) -> Result<(), String> {
    gl.active_texture(unit);
    gl.bind_texture(Gl::TEXTURE_3D, Some(texture));
    gl.pixel_storei(Gl::UNPACK_ALIGNMENT, 1);
    let result = gl.tex_sub_image_3d_with_opt_array_buffer_view(
        Gl::TEXTURE_3D,
        0,
        0,
        chunk.rows.start as i32,
        chunk.slices.start as i32,
        cols as i32,
        chunk.rows.len() as i32,
        chunk.slices.len() as i32,
        format,
        kind,
        Some(array),
    );
    gl.bind_texture(Gl::TEXTURE_3D, None);
    gl.active_texture(Gl::TEXTURE0);
    match result {
        Ok(()) if gl.get_error() == Gl::OUT_OF_MEMORY => Err(not_enough_memory()),
        Ok(()) => Ok(()),
        Err(e) => Err(format!("texSubImage3D: {e:?}")),
    }
}

/// The `RGBA8` target of the half-resolution image.
struct HalfTarget {
    framebuffer: WebGlFramebuffer,
    texture: WebGlTexture,
    size: (u32, u32),
}

/// Everything the shader needs of the uploaded volume for one image.
struct Geometry {
    world_to_tex: [f32; 16],
    voxel_lps: [f32; 9],
    box_min: [f32; 3],
    box_max: [f32; 3],
}

pub struct VolumeRenderer {
    gl: Gl,
    canvas: HtmlCanvasElement,
    program: WebGlProgram,
    vao: WebGlVertexArrayObject,
    quad: WebGlBuffer,
    uniforms: Uniforms,
    /// `MAX_3D_TEXTURE_SIZE` of this context.
    max_texture_size: usize,
    volume_texture: Option<WebGlTexture>,
    lut_texture: WebGlTexture,
    /// The transfer function in `lut_texture` (compared by value), its
    /// number of entries.
    lut: Option<(Lut, usize)>,
    upload: Option<Upload>,
    half: Option<HalfTarget>,
    /// The overlay (the PET) and its texture, uploaded after the CT.
    overlay: Option<OverlayUpload>,
    /// The overlay's colour table (`RGBA8` 256 × 1, unit 3) and the bytes it
    /// holds (compared by value).
    overlay_table: Option<(WebGlTexture, Vec<u8>)>,
    /// Bound on units 2 and 3 while no overlay is drawn, so that every
    /// sampler of the program is complete (no warning in Chromium): a
    /// 1 × 1 × 1 `R16F` volume and a 1 × 1 `RGBA8` table, never read
    /// (`u_overlay_render` = 0).
    empty_volume: WebGlTexture,
    empty_table: WebGlTexture,
    /// The mask textures of the surfaces (units 5 to 8), uploaded after the
    /// overlay.
    masks: Option<MaskUpload>,
    /// Bound on units 5 to 8 without a mask texture there (never read:
    /// `u_mask_count` stops before it): a 1 × 1 × 1 `RGBA8` volume.
    empty_mask: WebGlTexture,
}

impl VolumeRenderer {
    /// A `webgl2` context on `canvas` (`preserveDrawingBuffer`, no
    /// antialiasing) and the ray casting program; records the context's
    /// `MAX_3D_TEXTURE_SIZE` (`vrt::set_max_texture_size`), which bounds
    /// the reduction of the 3D volumes.
    pub fn new(canvas: &HtmlCanvasElement) -> Result<VolumeRenderer, String> {
        let gl = webgl2_context(canvas)?;
        let program = link_program(&gl, VOLUME_VERTEX, VOLUME_FRAGMENT)?;
        let vao = gl.create_vertex_array().ok_or("create_vertex_array")?;
        gl.bind_vertex_array(Some(&vao));
        let quad = gl.create_buffer().ok_or("create_buffer")?;
        gl.bind_buffer(Gl::ARRAY_BUFFER, Some(&quad));
        let corners =
            js_sys::Float32Array::from(&[-1.0f32, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0][..]);
        gl.buffer_data_with_array_buffer_view(Gl::ARRAY_BUFFER, &corners, Gl::STATIC_DRAW);
        let location = gl.get_attrib_location(&program, "a_position") as u32;
        gl.enable_vertex_attrib_array(location);
        gl.vertex_attrib_pointer_with_i32(location, 2, Gl::FLOAT, false, 0, 0);
        gl.bind_vertex_array(None);
        gl.bind_buffer(Gl::ARRAY_BUFFER, None);

        let uniforms = Uniforms::new(&gl, &program);
        let lut_texture = gl.create_texture().ok_or("create_texture")?;
        let max_texture_size = gl
            .get_parameter(Gl::MAX_3D_TEXTURE_SIZE)
            .ok()
            .and_then(|v| v.as_f64())
            .filter(|&v| v >= 1.0)
            .map_or(DEFAULT_MAX_TEXTURE_SIZE, |v| v as usize);
        set_max_texture_size(max_texture_size);
        gl.pixel_storei(Gl::UNPACK_ALIGNMENT, 1);
        let empty_volume = texture_3d(&gl, Gl::TEXTURE0 + OVERLAY_UNIT, [1, 1, 1], Gl::R16F)?;
        let empty_mask = texture_3d(&gl, Gl::TEXTURE0 + MASK_UNIT, [1, 1, 1], Gl::RGBA8)?;
        let empty_table = gl.create_texture().ok_or("create_texture")?;
        gl.active_texture(Gl::TEXTURE0 + OVERLAY_LUT_UNIT);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&empty_table));
        gl.tex_storage_2d(Gl::TEXTURE_2D, 1, Gl::RGBA8, 1, 1);
        set_table_parameters(&gl);
        gl.bind_texture(Gl::TEXTURE_2D, None);
        gl.active_texture(Gl::TEXTURE0);
        Ok(VolumeRenderer {
            gl,
            canvas: canvas.clone(),
            program,
            vao,
            quad,
            uniforms,
            max_texture_size,
            volume_texture: None,
            lut_texture,
            lut: None,
            upload: None,
            half: None,
            overlay: None,
            overlay_table: None,
            empty_volume,
            empty_table,
            masks: None,
            empty_mask,
        })
    }

    /// Allocates the 3D texture of `volume` (`texStorage3D`, `R16F`) and
    /// prepares its upload by `upload_step`; nothing to do if this very
    /// volume is already uploaded or uploading. Refuses a texture over
    /// `TEXTURE_BUDGET_BYTES` or `MAX_3D_TEXTURE_SIZE`, and reports an
    /// allocation the GPU cannot make (`OUT_OF_MEMORY`). `V` is `Volume`
    /// itself or what holds one (`vrt::VrtVolume`).
    pub fn begin_upload<V: Borrow<Volume> + 'static>(
        &mut self,
        volume: &Arc<V>,
    ) -> Result<(), String> {
        let same = self.upload.as_ref().is_some_and(|u| {
            u.error.is_none() && std::ptr::addr_eq(Arc::as_ptr(&u.volume), Arc::as_ptr(volume))
        });
        if same {
            return Ok(());
        }
        self.release_volume();
        let source: Arc<dyn Borrow<Volume>> = volume.clone();
        let Some(dims) = texture_dims((*source).borrow(), self.max_texture_size) else {
            return Err(too_large());
        };
        let texture = texture_3d(&self.gl, Gl::TEXTURE0, dims, Gl::R16F)?;
        self.volume_texture = Some(texture);
        self.upload = Some(Upload {
            volume: source,
            chunks: upload_chunks(dims, UPLOAD_SLAB_BYTES, 2),
            done: 0,
            error: None,
        });
        Ok(())
    }

    /// Allocates the overlay's 3D texture (the PET or the dose): `volume`
    /// reduced by `factors` (`Volume::reduced_grid`, `overlay_3d_reduction`),
    /// its values divided by `scale` (`Functional3d::texture_scale`), and
    /// prepares its upload by `upload_step`, after the CT's slabs; nothing
    /// to do if this very volume is already uploaded or uploading with the
    /// same scale and factors. As `begin_upload`: refuses a texture over
    /// `OVERLAY_TEXTURE_BUDGET_BYTES` or `MAX_3D_TEXTURE_SIZE`
    /// (`overlay_texture_dims`), reports `OUT_OF_MEMORY`. Keeps no reduced
    /// copy: each slab is reduced when it is uploaded (`chunk_f16_overlay`).
    pub fn begin_overlay_upload<V: Borrow<Volume> + 'static>(
        &mut self,
        volume: &Arc<V>,
        scale: f32,
        factors: [u32; 3],
    ) -> Result<(), String> {
        let scale = overlay_scale(scale);
        let same = self.overlay.as_ref().is_some_and(|o| {
            o.error.is_none()
                && std::ptr::addr_eq(Arc::as_ptr(&o.volume), Arc::as_ptr(volume))
                && o.scale == scale
                && o.factors == factors
        });
        if same {
            return Ok(());
        }
        self.release_overlay();
        let source: Arc<dyn Borrow<Volume>> = volume.clone();
        let native: &Volume = (*source).borrow();
        let (Some(grid), Some(world_to_tex), Some(voxel_lps)) = (
            native.reduced_grid(factors),
            overlay_world_to_tex(native, factors),
            overlay_voxel_lps(native, factors, scale),
        ) else {
            return Err(too_large());
        };
        let Some(dims) = overlay_texture_dims(grid.dims, self.max_texture_size) else {
            return Err(too_large());
        };
        let texture = texture_3d(&self.gl, Gl::TEXTURE0 + OVERLAY_UNIT, dims, Gl::R16F)?;
        self.overlay = Some(OverlayUpload {
            volume: source,
            texture,
            scale,
            factors,
            cols: dims[0],
            world_to_tex,
            voxel_lps,
            chunks: upload_chunks(dims, UPLOAD_SLAB_BYTES, 2),
            done: 0,
            error: None,
        });
        Ok(())
    }

    /// Forgets the overlay: frees its texture and its colour table; the
    /// next images show the CT alone.
    pub fn clear_overlay(&mut self) {
        self.release_overlay();
        if let Some((texture, _)) = self.overlay_table.take() {
            self.gl.delete_texture(Some(&texture));
        }
    }

    /// How far the overlay's upload went, in slabs; `None` without one.
    pub fn overlay_progress(&self) -> Option<UploadProgress> {
        self.overlay.as_ref().map(|o| UploadProgress {
            done: o.done,
            total: o.chunks.len(),
        })
    }

    /// Whether the whole overlay is on the GPU (drawing can show it).
    pub fn overlay_ready(&self) -> bool {
        self.overlay
            .as_ref()
            .is_some_and(|o| o.error.is_none() && o.done == o.chunks.len())
    }

    /// Why the overlay's upload stopped, if it failed (the CT is unaffected).
    pub fn overlay_error(&self) -> Option<&str> {
        self.overlay.as_ref().and_then(|o| o.error.as_deref())
    }

    /// Allocates the mask textures of the surfaces, one `RGBA8` 3D texture
    /// per mask (units 5 to 8, `texStorage3D`, `LINEAR`, `CLAMP_TO_EDGE`: the
    /// shader tests the footprint), and puts every slice of each in the
    /// upload queue (`upload_step`, after the CT and the overlay); nothing to
    /// do for the very masks already there (same grids, same texels). The
    /// previous textures are freed; no mask frees them all. Refuses more than
    /// `MASK_TEXTURES` masks, sides over `MAX_3D_TEXTURE_SIZE` or more than
    /// `MASK_TEXTURE_BUDGET_BYTES` in all (`mask_texture_dims`), texels that
    /// do not hold their grid, and reports an allocation the GPU cannot make
    /// (`OUT_OF_MEMORY`); the refusal is also `masks_error` (the CT and the
    /// overlay are unaffected).
    pub fn set_masks(&mut self, masks: &[MaskVolume]) -> Result<(), String> {
        let same = self.masks.as_ref().is_some_and(|m| {
            m.error.is_none()
                && m.masks.len() == masks.len()
                && m.masks.iter().zip(masks).all(|(a, b)| same_texels(a, b))
        });
        if same {
            return Ok(());
        }
        self.clear_masks();
        if masks.is_empty() {
            return Ok(());
        }
        match self.allocate_masks(masks) {
            Ok(textures) => {
                let queue: VecDeque<(usize, UploadChunk)> = masks
                    .iter()
                    .enumerate()
                    .flat_map(|(t, m)| {
                        mask_slice_chunks(m.grid.dims, 0..m.grid.dims[2])
                            .into_iter()
                            .map(move |chunk| (t, chunk))
                    })
                    .collect();
                self.masks = Some(MaskUpload {
                    masks: masks.to_vec(),
                    textures,
                    unfilled: queue.len(),
                    total: queue.len(),
                    queue,
                    error: None,
                });
                Ok(())
            }
            Err(e) => {
                self.masks = Some(MaskUpload {
                    masks: Vec::new(),
                    textures: Vec::new(),
                    queue: VecDeque::new(),
                    unfilled: 0,
                    total: 0,
                    error: Some(e.clone()),
                });
                Err(e)
            }
        }
    }

    /// The textures of `masks` (`set_masks`' checks), on units 5 onwards.
    fn allocate_masks(&self, masks: &[MaskVolume]) -> Result<Vec<WebGlTexture>, String> {
        if !masks.iter().all(holds_grid) {
            return Err("mask texels do not hold their grid".to_owned());
        }
        let grids: Vec<MaskGrid> = masks.iter().map(|m| m.grid).collect();
        let Some(dims) = mask_texture_dims(&grids, self.max_texture_size) else {
            return Err(too_large());
        };
        let mut textures = Vec::with_capacity(dims.len());
        for (i, d) in dims.into_iter().enumerate() {
            let unit = Gl::TEXTURE0 + MASK_UNIT + i as u32;
            match texture_3d(&self.gl, unit, d, Gl::RGBA8) {
                Ok(texture) => textures.push(texture),
                Err(e) => {
                    for texture in &textures {
                        self.gl.delete_texture(Some(texture));
                    }
                    return Err(e);
                }
            }
        }
        Ok(textures)
    }

    /// The texels of the uploaded masks changed in `changed` (texture,
    /// slices): `masks` (the same grids, their new texels) replace them and
    /// those slices join the upload queue (once each), uploaded after the CT
    /// and the overlay; the textures stay drawn meanwhile. Masks of other
    /// grids, or none uploaded: `set_masks` of `masks` (every slice).
    pub fn update_masks(&mut self, masks: &[MaskVolume], changed: &[(usize, Range<usize>)]) {
        let grids: Vec<MaskGrid> = masks.iter().map(|m| m.grid).collect();
        let fits = self
            .masks
            .as_ref()
            .is_some_and(|m| m.error.is_none() && m.holds(&grids) && masks.iter().all(holds_grid));
        let Some(upload) = self.masks.as_mut().filter(|_| fits) else {
            // The refusal is `masks_error`.
            let _ = self.set_masks(masks);
            return;
        };
        upload.masks = masks.to_vec();
        for (texture, slices) in changed {
            let Some(mask) = masks.get(*texture) else {
                continue;
            };
            for chunk in mask_slice_chunks(mask.grid.dims, slices.clone()) {
                let item = (*texture, chunk);
                if !upload.queue.contains(&item) {
                    upload.queue.push_back(item);
                }
            }
        }
    }

    /// Forgets the surfaces' masks: frees their textures; the next images
    /// show no surface.
    pub fn clear_masks(&mut self) {
        if let Some(upload) = self.masks.take() {
            for texture in &upload.textures {
                self.gl.delete_texture(Some(texture));
            }
        }
    }

    /// Whether a slab of the masks is left to upload (none stopped by an
    /// error).
    pub fn masks_pending(&self) -> bool {
        self.masks
            .as_ref()
            .is_some_and(|m| m.error.is_none() && !m.queue.is_empty())
    }

    /// Whether every texel of the masks given is on the GPU (their last
    /// update included).
    pub fn masks_ready(&self) -> bool {
        self.masks
            .as_ref()
            .is_some_and(|m| m.error.is_none() && !m.textures.is_empty() && m.queue.is_empty())
    }

    /// Why the masks are not drawn, if they were refused or their upload
    /// failed (the CT and the overlay are unaffected).
    pub fn masks_error(&self) -> Option<&str> {
        self.masks.as_ref().and_then(|m| m.error.as_deref())
    }

    /// How far the first upload of the masks given to `set_masks` went, in
    /// slabs, while it lasts (`None` once complete, stopped by an error, or
    /// without masks); the slices of an update (`update_masks`) are not
    /// counted: the textures stay drawn meanwhile.
    pub fn masks_progress(&self) -> Option<UploadProgress> {
        self.masks
            .as_ref()
            .filter(|m| m.error.is_none() && m.unfilled > 0)
            .map(|m| UploadProgress {
                done: m.total - m.unfilled,
                total: m.total,
            })
    }

    /// Whether `draw` would draw the objects of `surfaces`: at least one
    /// shown, on complete textures of their very grids.
    pub fn surfaces_drawable(&self, surfaces: &SurfaceUniforms) -> bool {
        surfaces.object_count > 0 && self.drawable_masks(surfaces).is_some()
    }

    /// The mask textures that `surfaces` can be drawn on: complete (their
    /// first upload done) and of its very grids.
    fn drawable_masks(&self, surfaces: &SurfaceUniforms) -> Option<&MaskUpload> {
        self.masks.as_ref().filter(|m| {
            m.error.is_none()
                && m.unfilled == 0
                && !m.textures.is_empty()
                && m.holds(&surfaces.grids)
        })
    }

    /// Uploads the next slab (at most `UPLOAD_SLAB_BYTES`): one in all per
    /// call, one call per animation frame — the CT's (given to
    /// `begin_upload`) until `done == total`, then the overlay's (given to
    /// `begin_overlay_upload`, `overlay_progress`), then the masks' (given to
    /// `set_masks` and `update_masks`, whole slices or rows of one). Each
    /// stops at its first error (`error`, `overlay_error`, `masks_error`).
    /// Returns the CT's progress.
    pub fn upload_step(&mut self) -> UploadProgress {
        let gl = &self.gl;
        let ct = self
            .upload
            .as_mut()
            .filter(|u| u.error.is_none() && u.done < u.chunks.len());
        if let (Some(upload), Some(texture)) = (ct, self.volume_texture.as_ref()) {
            let volume: &Volume = (*upload.volume).borrow();
            let chunk = &upload.chunks[upload.done];
            let data = chunk_f16(volume, chunk);
            match upload_slab(gl, Gl::TEXTURE0, texture, volume.cols, chunk, &data) {
                Ok(()) => upload.done += 1,
                Err(e) => upload.error = Some(e),
            }
        } else if let Some(overlay) = self.overlay.as_mut()
            && overlay.error.is_none()
            && let Some(chunk) = overlay.chunks.get(overlay.done)
        {
            let volume: &Volume = (*overlay.volume).borrow();
            let data = chunk_f16_overlay(volume, overlay.factors, chunk, overlay.scale);
            let unit = Gl::TEXTURE0 + OVERLAY_UNIT;
            match upload_slab(gl, unit, &overlay.texture, overlay.cols, chunk, &data) {
                Ok(()) => overlay.done += 1,
                Err(e) => overlay.error = Some(e),
            }
        } else if let Some(masks) = self.masks.as_mut()
            && masks.error.is_none()
            && let Some((texture, chunk)) = masks.queue.pop_front()
        {
            let unit = Gl::TEXTURE0 + MASK_UNIT + texture as u32;
            let result = match (masks.textures.get(texture), masks.masks.get(texture)) {
                (Some(t), Some(mask)) => upload_mask_slab(gl, unit, t, mask, &chunk),
                _ => Err(format!("mask texture {texture}")),
            };
            match result {
                Ok(()) => masks.unfilled = masks.unfilled.saturating_sub(1),
                Err(e) => masks.error = Some(e),
            }
        }
        self.upload_progress()
    }

    /// How far the upload of the CT's texture went, in slabs (what
    /// `upload_step` returns); nothing without one.
    pub fn upload_progress(&self) -> UploadProgress {
        self.upload
            .as_ref()
            .map_or_else(UploadProgress::default, |u| UploadProgress {
                done: u.done,
                total: u.chunks.len(),
            })
    }

    /// Whether `upload_step` has a slab left to upload: of the CT, of the
    /// overlay or of the masks (none stopped by an error).
    pub fn upload_pending(&self) -> bool {
        self.upload
            .as_ref()
            .is_some_and(|u| u.error.is_none() && u.done < u.chunks.len())
            || self
                .overlay
                .as_ref()
                .is_some_and(|o| o.error.is_none() && o.done < o.chunks.len())
            || self.masks_pending()
    }

    /// Whether the whole volume is on the GPU (drawing shows it).
    pub fn is_ready(&self) -> bool {
        self.volume_texture.is_some()
            && self
                .upload
                .as_ref()
                .is_some_and(|u| u.error.is_none() && u.done == u.chunks.len())
    }

    /// Why the last upload stopped, if it failed.
    pub fn error(&self) -> Option<&str> {
        self.upload.as_ref().and_then(|u| u.error.as_deref())
    }

    /// Waits until the GPU has drawn the image: what `?debug=1` measures as
    /// the drawing time. Reads one pixel of the canvas (`draw` leaves it
    /// bound): `gl.finish` returns at once in Chromium on a real GPU
    /// (0.1 ms measured for a 90 ms image), a read cannot.
    pub fn finish(&self) {
        let mut pixel = [0u8; 4];
        let _ = self.gl.read_pixels_with_opt_u8_array(
            0,
            0,
            1,
            1,
            Gl::RGBA,
            Gl::UNSIGNED_BYTE,
            Some(&mut pixel),
        );
    }

    /// Sets the drawing buffer size, in device pixels.
    pub fn resize(&self, width: u32, height: u32) {
        self.gl.viewport(0, 0, width as i32, height as i32);
    }

    /// Casts the uploaded volume through `camera` into the canvas, whose
    /// drawing buffer is `size` device pixels: one ray per pixel, as
    /// `raycast_pixel` of the same `params`, `camera` and `size`; when
    /// `interactive`, one ray per 2 × 2 block (`shader_pixel`) into the
    /// half-resolution target, then enlarged. Black until the volume is
    /// ready, or where the oracle draws nothing (empty crop box, step ≤ 0).
    /// With `overlay`, the uploaded overlay sampled along the same rays, as
    /// `raycast_pixel_fused` of that overlay; without one, or until the
    /// overlay's texture is complete, or with a table shorter than 256
    /// entries (the oracle then colours nothing; « Isosurfaces » reads no
    /// table, its shells are drawn all the same), or when the GPU refuses
    /// the table (the overlay then stops, `overlay_error`), the CT alone
    /// (`u_overlay_render` = 0). With `surfaces`, the objects it shows on
    /// the mask textures (`set_masks`), as `raycast_pixel_scene` of those
    /// masks and objects; without one, without a shown object, until the
    /// masks' first upload is complete, or when the textures hold other
    /// grids, no surface (`u_object_count` = 0).
    pub fn draw(
        &mut self,
        camera: &Camera3D,
        params: &RenderParams,
        overlay: Option<&OverlayParams>,
        surfaces: Option<&SurfaceUniforms>,
        size: (u32, u32),
        interactive: bool,
    ) -> Result<(), String> {
        let (width, height) = size;
        let gl = self.gl.clone();
        gl.bind_framebuffer(Gl::FRAMEBUFFER, None);
        gl.viewport(0, 0, width as i32, height as i32);
        gl.clear_color(0.0, 0.0, 0.0, 1.0);
        gl.clear(Gl::COLOR_BUFFER_BIT);
        // As `raycast::trace`: no step, no sample.
        let step = params.step_mm;
        if width == 0 || height == 0 || !self.is_ready() || step.is_nan() || step <= 0.0 {
            return Ok(());
        }
        let Some(geometry) = self.geometry(&params.crop) else {
            return Ok(());
        };
        let entries = self.upload_lut(&params.lut)?;
        // A colour table the GPU refuses stops the overlay (`overlay_error`),
        // not the CT, drawn alone.
        let overlay = match overlay {
            Some(p) if self.overlay_ready() && p.lut.len() >= OVERLAY_LUT_BYTES => {
                match self.upload_overlay_table(&p.lut[..OVERLAY_LUT_BYTES]) {
                    Ok(()) => Some(p),
                    Err(e) => {
                        if let Some(o) = self.overlay.as_mut() {
                            o.error = Some(e);
                        }
                        None
                    }
                }
            }
            // Its shells read no table (`OverlayBox::cross_shells`).
            Some(p) if self.overlay_ready() && p.render == OverlayRender::Isosurfaces => Some(p),
            _ => None,
        };
        // The surfaces, only on complete textures of their grids.
        let surfaces = surfaces.filter(|s| s.object_count > 0 && self.drawable_masks(s).is_some());
        let half = if interactive {
            self.half_target(half_size(size))
        } else {
            None
        };

        gl.use_program(Some(&self.program));
        gl.bind_vertex_array(Some(&self.vao));
        gl.disable(Gl::BLEND);
        // The overlay and its table, or the empty ones (never read).
        let overlay_texture = match (overlay, &self.overlay) {
            (Some(_), Some(o)) => &o.texture,
            _ => &self.empty_volume,
        };
        let overlay_table = match (overlay, &self.overlay_table) {
            (Some(_), Some((table, _))) => table,
            _ => &self.empty_table,
        };
        // The mask textures read, on units 5 onwards in the order of
        // `SurfaceUniforms::textures`; the empty one elsewhere (never read).
        let mask_textures = surfaces.and_then(|s| Some((s, self.drawable_masks(s)?)));
        for i in 0..MASK_TEXTURES {
            let texture = mask_textures
                .and_then(|(s, m)| m.textures.get(*s.textures.get(i)?))
                .unwrap_or(&self.empty_mask);
            gl.active_texture(Gl::TEXTURE0 + MASK_UNIT + i as u32);
            gl.bind_texture(Gl::TEXTURE_3D, Some(texture));
        }
        gl.active_texture(Gl::TEXTURE0 + OVERLAY_LUT_UNIT);
        gl.bind_texture(Gl::TEXTURE_2D, Some(overlay_table));
        gl.active_texture(Gl::TEXTURE0 + OVERLAY_UNIT);
        gl.bind_texture(Gl::TEXTURE_3D, Some(overlay_texture));
        gl.active_texture(Gl::TEXTURE1);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&self.lut_texture));
        gl.active_texture(Gl::TEXTURE0);
        gl.bind_texture(Gl::TEXTURE_3D, self.volume_texture.as_ref());
        self.set_uniforms(camera, params, size, &geometry, entries);
        self.set_overlay_uniforms(overlay);
        self.set_surface_uniforms(surfaces);

        let u = &self.uniforms;
        match half {
            Some((framebuffer, (w, h))) => {
                gl.bind_framebuffer(Gl::FRAMEBUFFER, Some(&framebuffer));
                gl.viewport(0, 0, w as i32, h as i32);
                gl.uniform1i(u.pixel_scale.as_ref(), 2);
                gl.draw_arrays(Gl::TRIANGLE_STRIP, 0, 4);
                // Each fragment's value lands at the centre of its 2 × 2
                // block (half a device pixel off the pixel it cast); the
                // block beyond an odd edge is clipped away.
                gl.bind_framebuffer(Gl::READ_FRAMEBUFFER, Some(&framebuffer));
                gl.bind_framebuffer(Gl::DRAW_FRAMEBUFFER, None);
                gl.viewport(0, 0, width as i32, height as i32);
                let (w, h) = (w as i32, h as i32);
                gl.blit_framebuffer(
                    0,
                    0,
                    w,
                    h,
                    0,
                    0,
                    2 * w,
                    2 * h,
                    Gl::COLOR_BUFFER_BIT,
                    Gl::LINEAR,
                );
                gl.bind_framebuffer(Gl::FRAMEBUFFER, None);
            }
            None => {
                gl.uniform1i(u.pixel_scale.as_ref(), 1);
                gl.draw_arrays(Gl::TRIANGLE_STRIP, 0, 4);
            }
        }
        gl.bind_vertex_array(None);
        gl.bind_texture(Gl::TEXTURE_3D, None);
        gl.active_texture(Gl::TEXTURE0 + OVERLAY_UNIT);
        gl.bind_texture(Gl::TEXTURE_3D, None);
        gl.active_texture(Gl::TEXTURE0 + OVERLAY_LUT_UNIT);
        gl.bind_texture(Gl::TEXTURE_2D, None);
        for i in 0..MASK_TEXTURES {
            gl.active_texture(Gl::TEXTURE0 + MASK_UNIT + i as u32);
            gl.bind_texture(Gl::TEXTURE_3D, None);
        }
        gl.active_texture(Gl::TEXTURE0);
        Ok(())
    }

    /// The surfaces' uniforms: the mask units always (complete samplers),
    /// and `u_object_count` = 0 without a surface drawn.
    fn set_surface_uniforms(&self, surfaces: Option<&SurfaceUniforms>) {
        let (gl, u) = (&self.gl, &self.uniforms);
        for (i, location) in u.masks.iter().enumerate() {
            gl.uniform1i(location.as_ref(), (MASK_UNIT + i as u32) as i32);
        }
        let Some(s) = surfaces else {
            gl.uniform1i(u.mask_count.as_ref(), 0);
            gl.uniform1i(u.object_count.as_ref(), 0);
            return;
        };
        gl.uniform1i(u.mask_count.as_ref(), s.textures.len() as i32);
        gl.uniform_matrix4fv_with_f32_array(u.mask_world_to_tex.as_ref(), false, &s.world_to_tex);
        gl.uniform_matrix3fv_with_f32_array(u.mask_voxel_lps.as_ref(), false, &s.voxel_lps);
        gl.uniform1i(u.object_count.as_ref(), s.object_count as i32);
        gl.uniform4fv_with_f32_array(u.object.as_ref(), &s.objects);
        gl.uniform2fv_with_f32_array(u.object_iso.as_ref(), &s.object_iso);
        gl.uniform4fv_with_f32_array(u.channel_iso_min.as_ref(), &s.iso_min);
        gl.uniform4fv_with_f32_array(u.channel_iso_max.as_ref(), &s.iso_max);
    }

    /// The overlay's uniforms: its units always (complete samplers), and
    /// `u_overlay_render` = 0 without an overlay drawn.
    fn set_overlay_uniforms(&self, overlay: Option<&OverlayParams>) {
        let (gl, u) = (&self.gl, &self.uniforms);
        gl.uniform1i(u.overlay.as_ref(), OVERLAY_UNIT as i32);
        gl.uniform1i(u.overlay_lut.as_ref(), OVERLAY_LUT_UNIT as i32);
        let (Some(params), Some(uploaded)) = (overlay, self.overlay.as_ref()) else {
            gl.uniform1i(u.overlay_render.as_ref(), render_code(None));
            gl.uniform1i(u.overlay_level_count.as_ref(), 0);
            return;
        };
        let values = overlay_uniforms(params, uploaded.scale);
        gl.uniform1i(u.overlay_render.as_ref(), values.render);
        gl.uniform_matrix4fv_with_f32_array(
            u.overlay_world_to_tex.as_ref(),
            false,
            &uploaded.world_to_tex,
        );
        let [lower, upper] = values.window;
        gl.uniform2f(u.overlay_window.as_ref(), lower, upper);
        gl.uniform1f(u.overlay_threshold.as_ref(), values.threshold);
        gl.uniform1f(u.overlay_opacity.as_ref(), values.opacity);
        gl.uniform1f(u.overlay_density.as_ref(), values.density);
        let (levels, count, shell_alpha) = overlay_level_uniforms(params, uploaded.scale);
        gl.uniform4fv_with_f32_array(u.overlay_levels.as_ref(), &levels);
        gl.uniform1i(u.overlay_level_count.as_ref(), count);
        gl.uniform4fv_with_f32_array(
            u.overlay_shell_levels.as_ref(),
            &shell_level_quads(&levels, count),
        );
        gl.uniform1f(u.overlay_shell_alpha.as_ref(), shell_alpha);
        gl.uniform_matrix3fv_with_f32_array(
            u.overlay_voxel_lps.as_ref(),
            false,
            &uploaded.voxel_lps,
        );
    }

    /// Sends the overlay's colour table (`OVERLAY_LUT_BYTES` RGBA bytes)
    /// unless it is the one in the texture (by value); creates the texture
    /// on its first use.
    fn upload_overlay_table(&mut self, bytes: &[u8]) -> Result<(), String> {
        if let Some((_, current)) = &self.overlay_table
            && current[..] == bytes[..]
        {
            return Ok(());
        }
        let gl = &self.gl;
        let texture = match self.overlay_table.take() {
            Some((texture, _)) => texture,
            None => gl.create_texture().ok_or("create_texture")?,
        };
        gl.active_texture(Gl::TEXTURE0 + OVERLAY_LUT_UNIT);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&texture));
        gl.pixel_storei(Gl::UNPACK_ALIGNMENT, 1);
        let result = gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
            Gl::TEXTURE_2D,
            0,
            Gl::RGBA8 as i32,
            (OVERLAY_LUT_BYTES / 4) as i32,
            1,
            0,
            Gl::RGBA,
            Gl::UNSIGNED_BYTE,
            Some(bytes),
        );
        set_table_parameters(gl);
        gl.bind_texture(Gl::TEXTURE_2D, None);
        gl.active_texture(Gl::TEXTURE0);
        if let Err(e) = result {
            gl.delete_texture(Some(&texture));
            return Err(format!("{e:?}"));
        }
        self.overlay_table = Some((texture, bytes.to_vec()));
        Ok(())
    }

    /// The uploaded volume's uniforms with crop box `crop`; `None` when the
    /// box holds nothing.
    fn geometry(&self, crop: &CropBox) -> Option<Geometry> {
        let volume: &Volume = (*self.upload.as_ref()?.volume).borrow();
        let (box_min, box_max) = crop_tex(volume, crop)?;
        Some(Geometry {
            world_to_tex: world_to_tex(volume),
            voxel_lps: voxel_lps(volume),
            box_min,
            box_max,
        })
    }

    fn set_uniforms(
        &self,
        camera: &Camera3D,
        params: &RenderParams,
        size: (u32, u32),
        geometry: &Geometry,
        entries: usize,
    ) {
        let (gl, u) = (&self.gl, &self.uniforms);
        let vec3 = |location: &Option<WebGlUniformLocation>, [x, y, z]: [f32; 3]| {
            gl.uniform3f(location.as_ref(), x, y, z);
        };
        gl.uniform1i(u.volume.as_ref(), 0);
        gl.uniform1i(u.lut.as_ref(), 1);
        gl.uniform2f(u.lut_range.as_ref(), params.lut.min_hu, params.lut.max_hu);
        gl.uniform1i(u.lut_size.as_ref(), entries as i32);
        gl.uniform2f(u.size.as_ref(), size.0 as f32, size.1 as f32);
        let c = camera_uniforms(camera);
        vec3(&u.target, c.target);
        vec3(&u.right, c.right);
        vec3(&u.up, c.up);
        vec3(&u.toward, c.toward);
        gl.uniform1f(u.scale.as_ref(), c.scale);
        gl.uniform1i(u.perspective.as_ref(), c.perspective);
        vec3(&u.eye, c.eye);
        gl.uniform_matrix4fv_with_f32_array(u.world_to_tex.as_ref(), false, &geometry.world_to_tex);
        gl.uniform_matrix3fv_with_f32_array(u.voxel_lps.as_ref(), false, &geometry.voxel_lps);
        let [x, y, z] = geometry.box_min;
        gl.uniform3f(u.box_min.as_ref(), x, y, z);
        let [x, y, z] = geometry.box_max;
        gl.uniform3f(u.box_max.as_ref(), x, y, z);
        gl.uniform1f(u.step_mm.as_ref(), params.step_mm);
        gl.uniform1i(u.mode.as_ref(), mode_code(params.mode));
        gl.uniform2f(
            u.voi.as_ref(),
            params.voi.center as f32,
            params.voi.width as f32,
        );
        gl.uniform1i(
            u.voi_function.as_ref(),
            voi_function_code(params.voi.function),
        );
        let s = &params.shading;
        gl.uniform3f(u.shading.as_ref(), s.ambient, s.diffuse, s.specular);
        gl.uniform1f(u.shininess.as_ref(), s.shininess);
        gl.uniform1i(u.shade.as_ref(), i32::from(s.enabled));
        gl.uniform1i(u.jitter.as_ref(), i32::from(params.jitter));
        gl.uniform1f(u.drr_shift.as_ref(), params.drr_shift);
    }

    /// Uploads `lut` unless it is the one in the texture (by value);
    /// returns its number of entries.
    fn upload_lut(&mut self, lut: &Lut) -> Result<usize, String> {
        if let Some((current, entries)) = &self.lut
            && current == lut
        {
            return Ok(*entries);
        }
        let (texels, entries, rows) = lut_texels(lut);
        let gl = &self.gl;
        gl.active_texture(Gl::TEXTURE1);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&self.lut_texture));
        let values = js_sys::Float32Array::from(&texels[..]);
        let result = gl
            .tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_array_buffer_view(
                Gl::TEXTURE_2D,
                0,
                Gl::RGBA32F as i32,
                LUT_WIDTH as i32,
                rows as i32,
                0,
                Gl::RGBA,
                Gl::FLOAT,
                Some(&values),
            );
        // Read by texelFetch only: NEAREST keeps the float texture complete
        // without OES_texture_float_linear.
        set_table_parameters(gl);
        gl.active_texture(Gl::TEXTURE0);
        result.map_err(|e| format!("{e:?}"))?;
        self.lut = Some((lut.clone(), entries));
        Ok(entries)
    }

    /// The framebuffer of the half-resolution target of `size`, created or
    /// resized as needed; `None` if it cannot be made (the image is then
    /// cast at full resolution).
    fn half_target(&mut self, size: (u32, u32)) -> Option<(WebGlFramebuffer, (u32, u32))> {
        if let Some(target) = &self.half
            && target.size == size
        {
            return Some((target.framebuffer.clone(), size));
        }
        self.release_half();
        let gl = &self.gl;
        let texture = gl.create_texture()?;
        let Some(framebuffer) = gl.create_framebuffer() else {
            gl.delete_texture(Some(&texture));
            return None;
        };
        // On a unit the program does not sample.
        gl.active_texture(Gl::TEXTURE0 + SPARE_UNIT);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&texture));
        gl.tex_storage_2d(Gl::TEXTURE_2D, 1, Gl::RGBA8, size.0 as i32, size.1 as i32);
        for (parameter, value) in [
            (Gl::TEXTURE_MIN_FILTER, Gl::NEAREST),
            (Gl::TEXTURE_MAG_FILTER, Gl::NEAREST),
            (Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE),
            (Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameteri(Gl::TEXTURE_2D, parameter, value as i32);
        }
        gl.bind_texture(Gl::TEXTURE_2D, None);
        gl.active_texture(Gl::TEXTURE0);
        gl.bind_framebuffer(Gl::FRAMEBUFFER, Some(&framebuffer));
        gl.framebuffer_texture_2d(
            Gl::FRAMEBUFFER,
            Gl::COLOR_ATTACHMENT0,
            Gl::TEXTURE_2D,
            Some(&texture),
            0,
        );
        let complete = gl.check_framebuffer_status(Gl::FRAMEBUFFER) == Gl::FRAMEBUFFER_COMPLETE;
        gl.bind_framebuffer(Gl::FRAMEBUFFER, None);
        if !complete {
            gl.delete_framebuffer(Some(&framebuffer));
            gl.delete_texture(Some(&texture));
            return None;
        }
        self.half = Some(HalfTarget {
            framebuffer: framebuffer.clone(),
            texture,
            size,
        });
        Some((framebuffer, size))
    }

    fn release_half(&mut self) {
        if let Some(target) = self.half.take() {
            self.gl.delete_framebuffer(Some(&target.framebuffer));
            self.gl.delete_texture(Some(&target.texture));
        }
    }

    fn release_volume(&mut self) {
        if let Some(texture) = self.volume_texture.take() {
            self.gl.delete_texture(Some(&texture));
        }
        self.upload = None;
    }

    /// Frees the overlay's texture (its table is kept for the next one).
    fn release_overlay(&mut self) {
        if let Some(overlay) = self.overlay.take() {
            self.gl.delete_texture(Some(&overlay.texture));
        }
    }
}

impl Drop for VolumeRenderer {
    /// Frees the volume and LUT textures, the overlay's texture and table,
    /// the mask textures, the empty overlay and mask textures, the
    /// half-resolution target, the quad and the program; the context is lost
    /// once the canvas has left the document (as `GlRenderer`).
    fn drop(&mut self) {
        self.release_volume();
        self.clear_overlay();
        self.clear_masks();
        self.release_half();
        self.gl.delete_texture(Some(&self.empty_volume));
        self.gl.delete_texture(Some(&self.empty_table));
        self.gl.delete_texture(Some(&self.empty_mask));
        self.gl.delete_texture(Some(&self.lut_texture));
        self.gl.delete_vertex_array(Some(&self.vao));
        self.gl.delete_buffer(Some(&self.quad));
        self.gl.delete_program(Some(&self.program));
        release_context(&self.gl, &self.canvas);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vrt::overlay_3d_reduction_of;
    use oxideviewer_core::json::DicomJson;
    use oxideviewer_core::rtplan::beam_frame;
    use oxideviewer_core::stack::ImageStack;
    use oxideviewer_core::study::InstanceMeta;
    use oxideviewer_core::volume::VolumeBuilder;
    use oxideviewer_core::vrt::IsoLevel;
    use oxideviewer_core::vrt::mask::{IndexBox, NativeGrid};
    use oxideviewer_core::vrt::{LUT_SIZE, View, bake_lut, lut_sample, preset};
    use serde_json::json;

    fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    /// The stack and frames of a `cols × rows × slices` volume of `pixel`
    /// (row, column) spacings, images along `iop` from `first`, slices
    /// listed along `step` (in the given order, so a step against the
    /// normal of the images makes a left-handed volume); voxel values from
    /// `f` at their centres.
    fn stack_frames(
        (cols, rows, slices): (usize, usize, usize),
        pixel: [f64; 2],
        iop: [f64; 6],
        first: Vec3,
        step: Vec3,
        f: impl Fn(Vec3) -> f32,
    ) -> (ImageStack, Vec<Vec<f32>>) {
        let instances = (0..slices)
            .map(|k| {
                let p = first + step.scale(k as f64);
                InstanceMeta::from_json(
                    &DicomJson::from_value(json!({
                        "0020000D": {"vr": "UI", "Value": ["1"]},
                        "0020000E": {"vr": "UI", "Value": ["2"]},
                        "00080018": {"vr": "UI", "Value": [format!("3.{k}")]},
                        "00280010": {"vr": "US", "Value": [rows]},
                        "00280011": {"vr": "US", "Value": [cols]},
                        "00280100": {"vr": "US", "Value": [16]},
                        "00200032": {"vr": "DS", "Value": [p.x, p.y, p.z]},
                        "00200037": {"vr": "DS", "Value": iop},
                        "00280030": {"vr": "DS", "Value": pixel}
                    }))
                    .unwrap(),
                )
                .unwrap()
            })
            .collect();
        let stack = ImageStack::from_series(instances);
        let frames: Vec<Vec<f32>> = (0..stack.len())
            .map(|k| {
                let plane = stack.plane(k).unwrap();
                (0..rows * cols)
                    .map(|i| f(plane.pixel_to_world((i % cols) as f64, (i / cols) as f64)))
                    .collect()
            })
            .collect();
        (stack, frames)
    }

    /// Oblique images (rows turned 30° about z, columns tilted down), slices
    /// listed against their normal: a left-handed, anisotropic volume.
    fn oblique(f: impl Fn(Vec3) -> f32) -> Volume {
        let (stack, frames) = oblique_frames(f);
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        Volume::from_stack(&stack, &refs, 1 << 30).unwrap()
    }

    fn oblique_frames(f: impl Fn(Vec3) -> f32) -> (ImageStack, Vec<Vec<f32>>) {
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let row = v(c, s, 0.0);
        let col = v(-s, c, 0.0).scale(0.8) + v(0.0, 0.0, -0.6);
        let normal = row.cross(col);
        stack_frames(
            (7, 5, 4),
            [1.5, 0.75],
            [row.x, row.y, row.z, col.x, col.y, col.z],
            v(-12.0, 40.0, 900.0),
            normal.scale(-2.5),
            f,
        )
    }

    /// The oblique volume and the oracle's volume of it reduced by `factors`
    /// (`VolumeBuilder::reduced`, what the 3D builds for a large series).
    fn oblique_reduced(f: impl Fn(Vec3) -> f32, factors: [u32; 3]) -> (Volume, Volume) {
        let (stack, frames) = oblique_frames(f);
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        let native = Volume::from_stack(&stack, &refs, 1 << 30).unwrap();
        let mut builder = VolumeBuilder::reduced(&stack, 1 << 30, factors).unwrap();
        for (k, frame) in frames.iter().enumerate() {
            assert!(builder.insert(k, frame));
        }
        (native, builder.finish().unwrap())
    }

    fn mat4_apply(m: &[f32; 16], p: Vec3) -> [f64; 3] {
        let m: Vec<f64> = m.iter().map(|&x| f64::from(x)).collect();
        std::array::from_fn(|r| m[r] * p.x + m[4 + r] * p.y + m[8 + r] * p.z + m[12 + r])
    }

    #[test]
    fn world_to_tex_is_the_oracles_voxel_index() {
        let vol = oblique(|_| 0.0);
        assert!(
            vol.row_cosines.cross(vol.col_cosines).dot(vol.normal) < 0.0,
            "left-handed"
        );
        let m = world_to_tex(&vol);
        assert_eq!(
            m[3..16].iter().step_by(4).copied().collect::<Vec<_>>(),
            [0.0, 0.0, 0.0, 1.0]
        );
        let n = [vol.cols as f64, vol.rows as f64, vol.slices as f64];
        for p in [
            vol.origin,
            v(-12.0, 40.0, 900.0),
            v(0.0, 0.0, 0.0),
            v(3.7, 51.2, 893.4),
            vol.corners()[7],
        ] {
            let (c, r, k) = vol.world_to_voxel(p);
            let tex = mat4_apply(&m, p);
            for (i, index) in [c, r, k].into_iter().enumerate() {
                let expected = (index + 0.5) / n[i];
                assert!((tex[i] - expected).abs() < 1e-5, "{p:?} axis {i}: {tex:?}");
            }
        }
        // The footprint's corners are the faces of the unit cube.
        let corners = vol.corners();
        for (i, corner) in corners.iter().enumerate() {
            let tex = mat4_apply(&m, *corner);
            for (axis, t) in tex.into_iter().enumerate() {
                let expected = f64::from(i >> axis & 1 == 1);
                assert!((t - expected).abs() < 1e-5, "corner {i} axis {axis}: {t}");
            }
        }
    }

    #[test]
    fn voxel_lps_turns_centred_differences_into_the_gradient() {
        // A linear field: its centred differences one voxel apart, through
        // u_voxel_lps, give its gradient in patient space.
        let gradient = v(3.0, -7.0, 11.0);
        let vol = oblique(|p| (p - v(-12.0, 40.0, 900.0)).dot(gradient) as f32);
        let m: Vec<f64> = voxel_lps(&vol).iter().map(|&x| f64::from(x)).collect();
        let at = (3.0, 2.0, 1.5);
        let sample =
            |d: [f64; 3]| f64::from(vol.sample_index((at.0 + d[0], at.1 + d[1], at.2 + d[2])));
        let difference: [f64; 3] = std::array::from_fn(|i| {
            let mut e = [0.0; 3];
            e[i] = 1.0;
            sample(e) - sample(e.map(|x| -x))
        });
        let g: [f64; 3] =
            std::array::from_fn(|r| (0..3).map(|i| m[i * 3 + r] * difference[i]).sum());
        for (got, want) in g.into_iter().zip([gradient.x, gradient.y, gradient.z]) {
            assert!((got - want).abs() < 1e-3, "{g:?}");
        }
    }

    #[test]
    fn crop_box_in_texture_coordinates() {
        let vol = oblique(|_| 0.0);
        // Extent: 7 × 0.75, 5 × 1.5, 4 × 2.5 mm.
        let full = CropBox::full(&vol);
        assert!((full.max[0] - 5.25).abs() < 1e-9 && (full.max[2] - 10.0).abs() < 1e-9);
        assert_eq!(crop_tex(&vol, &full), Some(([0.0; 3], [1.0; 3])));
        let mut crop = full;
        crop.min[0] = full.max[0] / 2.0;
        crop.max[2] = full.max[2] / 2.0;
        crop.min[1] = -4.0;
        assert_eq!(
            crop_tex(&vol, &crop),
            Some(([0.5, 0.0, 0.0], [1.0, 1.0, 0.5]))
        );
        // Empty, reversed, beyond the volume, NaN: nothing drawn.
        let mut empty = full;
        empty.max[1] = 0.0;
        assert_eq!(crop_tex(&vol, &empty), None);
        let mut reversed = full;
        (reversed.min[2], reversed.max[2]) = (8.0, 2.0);
        assert_eq!(crop_tex(&vol, &reversed), None);
        let mut beyond = full;
        (beyond.min[0], beyond.max[0]) = (100.0, 200.0);
        assert_eq!(crop_tex(&vol, &beyond), None);
        let mut nan = full;
        nan.min[1] = f64::NAN;
        assert_eq!(crop_tex(&vol, &nan), None);
    }

    #[test]
    fn slabs_cover_the_volume_in_order_within_2_mib() {
        let check = |dims: [usize; 3], expected: usize| {
            let chunks = upload_chunks(dims, UPLOAD_SLAB_BYTES, 2);
            assert_eq!(chunks.len(), expected, "{dims:?}");
            let mut next = 0;
            for chunk in &chunks {
                assert!(
                    chunk.slices.len() == 1 || chunk.rows == (0..dims[1]),
                    "{chunk:?}"
                );
                let start = (chunk.slices.start * dims[1] + chunk.rows.start) * dims[0];
                let voxels = chunk.slices.len() * chunk.rows.len() * dims[0];
                assert_eq!(start, next, "{dims:?} {chunk:?}");
                assert!(voxels as u64 * 2 <= UPLOAD_SLAB_BYTES, "{chunk:?}");
                next = start + voxels;
            }
            assert_eq!(next, dims.iter().product::<usize>());
        };
        // 512 KiB slices: 4 a slab; 128 KiB slices: 16.
        check([512, 512, 600], 150);
        check([512, 512, 4], 1);
        check([256, 256, 64], 4);
        // Slices of exactly 2 MiB, then over: rows of one slice.
        check([1024, 1024, 16], 16);
        check([2048, 2048, 16], 64);
        check([4096, 4096, 2], 32);
        check([3, 2, 1], 1);
        assert!(upload_chunks([0, 4, 4], UPLOAD_SLAB_BYTES, 2).is_empty());
        // At least a row, or a slice, even beyond the slab size.
        assert_eq!(upload_chunks([4, 3, 2], 2, 2).len(), 6);
        assert_eq!(upload_chunks([4, 3, 2], 30, 2).len(), 2);
    }

    #[test]
    fn chunks_hold_their_half_floats() {
        let vol = oblique(|p| (p.x * 10.0 + p.y) as f32);
        let all = slab_f16(&vol, 0..vol.slices);
        let plane = vol.cols * vol.rows;
        for max in [2, 30, 200, 1 << 20] {
            let mut joined = Vec::new();
            for chunk in upload_chunks([vol.cols, vol.rows, vol.slices], max, 2) {
                let data = chunk_f16(&vol, &chunk);
                assert_eq!(data.len(), chunk.slices.len() * chunk.rows.len() * vol.cols);
                joined.extend(data);
            }
            assert_eq!(joined, all, "{max}");
        }
        let rows = UploadChunk {
            slices: 2..3,
            rows: 1..3,
        };
        let start = 2 * plane + vol.cols;
        let expected: Vec<u16> = vol.values()[start..start + 2 * vol.cols]
            .iter()
            .map(|&x| f32_to_f16_bits(x))
            .collect();
        assert_eq!(chunk_f16(&vol, &rows), expected);
    }

    #[test]
    fn textures_within_the_budget_and_the_side() {
        let vol = oblique(|_| 0.0);
        assert_eq!(texture_dims(&vol, 2048), Some([7, 5, 4]));
        assert_eq!(texture_dims(&vol, 6), None);
        assert_eq!(texture_dims(&vol, 7), Some([7, 5, 4]));
        assert_eq!(TEXTURE_BUDGET_BYTES, 128 << 20);
    }

    #[test]
    fn lut_texels_are_the_entries_row_after_row() {
        let lut = bake_lut(&preset("bone").unwrap().tf, 1.0, LUT_SIZE);
        let (texels, entries, rows) = lut_texels(&lut);
        assert_eq!((entries, rows), (4096, 64));
        assert_eq!(texels.len(), 64 * 64 * 4);
        // texelFetch(ivec2(i % 64, i / 64)) reads entry i.
        for i in [0, 1, 63, 64, 1000, 4095] {
            let (x, y) = (i % LUT_WIDTH, i / LUT_WIDTH);
            let texel = &texels[(y * LUT_WIDTH + x) * 4..][..4];
            assert_eq!(texel, &lut.rgba[i * 4..][..4], "{i}");
        }
        // The shader's interpolation between entries i and i + 1 is lut_sample.
        let span = lut.max_hu - lut.min_hu;
        for hu in [
            -3100.0f32, -2000.0, 149.0, 151.3, 300.0, 699.9, 2999.0, 5000.0,
        ] {
            let x = ((hu - lut.min_hu) / span).clamp(0.0, 1.0) * (entries - 1) as f32;
            let i0 = (x.floor() as usize).min(entries - 1);
            let i1 = (i0 + 1).min(entries - 1);
            let fetch =
                |i: usize| &texels[((i / LUT_WIDTH) * LUT_WIDTH + i % LUT_WIDTH) * 4..][..4];
            let t = x - i0 as f32;
            let (a, b) = (fetch(i0), fetch(i1));
            let got: [f32; 4] = std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t);
            assert_eq!(got, lut_sample(&lut, hu), "{hu}");
        }
        // A short LUT is padded; an empty one is one transparent entry.
        let short = Lut {
            min_hu: 0.0,
            max_hu: 1.0,
            rgba: vec![0.5; 70 * 4],
        };
        let (texels, entries, rows) = lut_texels(&short);
        assert_eq!((entries, rows, texels.len()), (70, 2, 128 * 4));
        assert_eq!(texels[70 * 4..].iter().copied().fold(0.0, f32::max), 0.0);
        let empty = Lut {
            min_hu: 0.0,
            max_hu: 1.0,
            rgba: Vec::new(),
        };
        assert_eq!(lut_texels(&empty), (vec![0.0; 64 * 4], 1, 1));
    }

    #[test]
    fn fragments_cast_the_oracles_pixels() {
        // Full resolution: GL rows count from the bottom, the oracle's from the top.
        assert_eq!(shader_pixel((0, 0), 1, 480), (0, 479));
        assert_eq!(shader_pixel((639, 479), 1, 480), (639, 0));
        // Half resolution: the bottom-left pixel of each 2 × 2 block, inside
        // the image for even and odd sizes.
        for size in [(640, 480), (641, 481), (1, 1), (3, 2)] {
            let (w, h) = half_size(size);
            assert_eq!((w, h), (size.0.div_ceil(2), size.1.div_ceil(2)));
            for frag in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
                let (x, y) = shader_pixel(frag, 2, size.1);
                assert!(x < size.0 && y < size.1, "{size:?} {frag:?}");
                // GL row of that pixel: the block's bottom row.
                assert_eq!(size.1 - 1 - y, 2 * frag.1);
                assert_eq!(x, 2 * frag.0);
            }
        }
        assert_eq!(shader_pixel((0, 240), 2, 481), (0, 0));
    }

    #[test]
    fn codes_match_the_shader() {
        assert_eq!(mode_code(Mode::Composite), 0);
        assert_eq!(mode_code(Mode::Mip), 1);
        assert_eq!(mode_code(Mode::MinIp), 2);
        assert_eq!(mode_code(Mode::Drr), 3);
        assert_eq!(voi_function_code(VoiFunction::Linear), 0);
        assert_eq!(voi_function_code(VoiFunction::LinearExact), 1);
        assert_eq!(voi_function_code(VoiFunction::Sigmoid), 2);
        // The shader's constants are the oracle's.
        for line in [
            "const int MAX_STEPS = 4096;",
            "const int LUT_WIDTH = 64;",
            "const float OPAQUE = 0.98;",
            "const float SHADE_ALPHA = 1.0 / 255.0;",
            "const float MIN_GRADIENT = 1.0;",
        ] {
            assert!(VOLUME_FRAGMENT.contains(line), "{line}");
        }
        assert_eq!(oxideviewer_core::vrt::MAX_STEPS, 4096);
        assert_eq!(LUT_SIZE, LUT_WIDTH * LUT_WIDTH);
    }

    /// Centre of native voxel `(c, r, k)` of `volume`.
    fn voxel_centre(volume: &Volume, (c, r, k): (f64, f64, f64)) -> Vec3 {
        volume.origin
            + volume.row_cosines.scale(c * volume.col_spacing)
            + volume.col_cosines.scale(r * volume.row_spacing)
            + volume.normal.scale(k * volume.slice_spacing)
    }

    #[test]
    fn overlay_world_to_tex_is_the_oracles_index() {
        let field = |p: Vec3| (p.x - 2.0 * p.y + p.z) as f32;
        // Without a reduction: the matrix of the CT's texture, the oracle's
        // (index + ½) / n (`world_to_tex_is_the_oracles_voxel_index`).
        let vol = oblique(field);
        assert_eq!(
            overlay_world_to_tex(&vol, [1, 1, 1]),
            Some(world_to_tex(&vol))
        );
        // Reduced (incomplete edge blocks on every axis): the oracle's indices
        // in the volume that the builder reduces by the same factors.
        for factors in [[2, 2, 3], [3, 1, 2], [1, 5, 4], [7, 5, 1]] {
            let (native, reduced) = oblique_reduced(field, factors);
            let m = overlay_world_to_tex(&native, factors).unwrap();
            assert_eq!(
                m[3..16].iter().step_by(4).copied().collect::<Vec<_>>(),
                [0.0, 0.0, 0.0, 1.0]
            );
            let n = [reduced.cols, reduced.rows, reduced.slices].map(|x| x as f64);
            let mut points = vec![
                native.origin,
                reduced.origin,
                v(0.0, 0.0, 0.0),
                v(3.7, 51.2, 893.4),
                // Native and reduced voxel centres.
                voxel_centre(&native, (6.0, 4.0, 3.0)),
                voxel_centre(&native, (2.0, 1.0, 1.0)),
                voxel_centre(&reduced, (1.0, 1.0, 1.0)),
                voxel_centre(&reduced, (n[0] - 1.0, n[1] - 1.0, n[2] - 1.0)),
            ];
            points.extend(native.corners());
            for p in points {
                let (c, r, k) = reduced.world_to_voxel(p);
                let tex = mat4_apply(&m, p);
                for (i, index) in [c, r, k].into_iter().enumerate() {
                    let expected = (index + 0.5) / n[i];
                    assert!(
                        (tex[i] - expected).abs() < 1e-5,
                        "{factors:?} {p:?} axis {i}: {tex:?}"
                    );
                }
            }
            // The footprint of the reduced voxels is the unit cube: the
            // shader's test of every coordinate in [0, 1].
            for (i, corner) in reduced.corners().iter().enumerate() {
                let tex = mat4_apply(&m, *corner);
                for (axis, t) in tex.into_iter().enumerate() {
                    let expected = f64::from(i >> axis & 1 == 1);
                    assert!((t - expected).abs() < 1e-5, "{factors:?} corner {i}: {t}");
                }
            }
        }
        assert_eq!(overlay_world_to_tex(&vol, [0, 1, 1]), None);
    }

    #[test]
    fn overlay_chunks_are_reduced_and_scaled() {
        let vol = oblique(|p| (p.x * 10.0 + p.y) as f32);
        let scale = 7.5f32;
        for factors in [[1, 1, 1], [2, 2, 3], [3, 1, 2], [7, 5, 4]] {
            let grid = vol.reduced_grid(factors).unwrap();
            let [cols, rows, slices] = grid.dims;
            let expected: Vec<u16> = vol
                .reduced_slices(factors, 0..slices)
                .iter()
                .map(|&x| f32_to_f16_bits(x / scale))
                .collect();
            assert_eq!(expected.len(), cols * rows * slices);
            // Whole reduced slices, several or one a slab, then rows of one.
            for max in [2, 4, 12, 30, 200, UPLOAD_SLAB_BYTES] {
                let mut joined = Vec::new();
                for chunk in upload_chunks(grid.dims, max, 2) {
                    let data = chunk_f16_overlay(&vol, factors, &chunk, scale);
                    let start = (chunk.slices.start * rows + chunk.rows.start) * cols;
                    assert_eq!(start, joined.len(), "{factors:?} {max} {chunk:?}");
                    assert_eq!(data.len(), chunk.slices.len() * chunk.rows.len() * cols);
                    if max >= cols as u64 * 2 {
                        assert!(data.len() as u64 * 2 <= max, "{factors:?} {max}");
                    }
                    joined.extend(data);
                }
                assert_eq!(joined, expected, "{factors:?} {max}");
            }
        }
        // Without a reduction and with scale 1, the CT's half floats.
        let whole = UploadChunk {
            slices: 1..3,
            rows: 0..vol.rows,
        };
        assert_eq!(
            chunk_f16_overlay(&vol, [1, 1, 1], &whole, 1.0),
            chunk_f16(&vol, &whole)
        );
        // An activity beyond the half floats' 65 504, normalised by its scale.
        let hot = oblique(|p| if p.z > 895.0 { 1.0e6 } else { 1500.5 });
        let data = chunk_f16_overlay(&hot, [1, 1, 1], &whole, 1.0e6);
        assert!(data.contains(&f32_to_f16_bits(1.0)));
        assert!(data.contains(&f32_to_f16_bits(1500.5 / 1.0e6)));
        // A scale that is not a positive number divides by 1.
        for bad in [0.0, -2.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                chunk_f16_overlay(&vol, [1, 1, 1], &whole, bad),
                chunk_f16(&vol, &whole),
                "{bad}"
            );
        }
    }

    #[test]
    fn overlay_texture_within_budget() {
        assert_eq!(OVERLAY_TEXTURE_BUDGET_BYTES, 64 << 20);
        assert_eq!(OVERLAY_TEXTURE_BUDGET_BYTES, OVERLAY_3D_BUDGET_VOXELS * 2);
        // The seed's PET; exactly 64 MiB; one slice more.
        assert_eq!(overlay_texture_dims([64, 64, 32], 2048), Some([64, 64, 32]));
        assert_eq!(
            overlay_texture_dims([512, 512, 128], 2048),
            Some([512, 512, 128])
        );
        assert_eq!(overlay_texture_dims([512, 512, 129], 2048), None);
        // A Vision PET: refused native, accepted reduced as the 3D reduces it.
        assert_eq!(overlay_texture_dims([440, 440, 600], 2048), None);
        let f = overlay_3d_reduction_of([440, 440, 600], [1.65, 1.65, 1.65]);
        let reduced = [
            440usize.div_ceil(f[0] as usize),
            440usize.div_ceil(f[1] as usize),
            600usize.div_ceil(f[2] as usize),
        ];
        assert_eq!(overlay_texture_dims(reduced, 2048), Some(reduced));
        // MAX_3D_TEXTURE_SIZE, empty and overflowing sizes.
        assert_eq!(overlay_texture_dims([64, 64, 32], 63), None);
        assert_eq!(overlay_texture_dims([64, 64, 32], 64), Some([64, 64, 32]));
        assert_eq!(overlay_texture_dims([0, 64, 32], 2048), None);
        assert_eq!(
            overlay_texture_dims([usize::MAX, usize::MAX, 2], usize::MAX),
            None
        );
        // The CT's budget is unchanged.
        assert_eq!(overlay_texture_dims([512, 512, 256], 2048), None);
        let ct = oblique(|_| 0.0);
        assert_eq!(texture_dims(&ct, 2048), Some([7, 5, 4]));
    }

    #[test]
    fn overlay_uniforms_divide_the_window_by_the_scale() {
        let params = OverlayParams {
            render: OverlayRender::Mip,
            lut: vec![255; OVERLAY_LUT_BYTES],
            lower: 0.0,
            upper: 5000.0,
            threshold: 2500.0,
            opacity: 0.5,
            density: 0.5,
            levels: Vec::new(),
        };
        let u = overlay_uniforms(&params, 1000.0);
        assert_eq!(
            u,
            OverlayUniforms {
                render: 1,
                window: [0.0, 5.0],
                threshold: 2.5,
                opacity: 0.5,
                density: 0.5,
            }
        );
        let volume = OverlayParams {
            render: OverlayRender::Volume,
            lower: -300.0,
            opacity: 1.5,
            ..params.clone()
        };
        let u = overlay_uniforms(&volume, 1.0e6);
        assert_eq!(u.render, 2);
        assert_eq!(u.window, [-3.0e-4, 5.0e-3]);
        assert_eq!(u.threshold, 2.5e-3);
        // The oracle clamps the opacity to 0–1; NaN draws nothing.
        assert_eq!(u.opacity, 1.0);
        let nan = OverlayParams {
            opacity: f64::NAN,
            ..params.clone()
        };
        assert_eq!(overlay_uniforms(&nan, 1.0).opacity, 0.0);
        // The scale of the texture's values: a bad one is 1.
        assert_eq!(overlay_uniforms(&params, 0.0).window, [0.0, 5000.0]);
        assert_eq!(overlay_uniforms(&params, f32::NAN).threshold, 2500.0);
    }

    #[test]
    fn overlay_codes_match_the_shader() {
        assert_eq!(render_code(None), 0);
        assert_eq!(render_code(Some(OverlayRender::Mip)), 1);
        assert_eq!(render_code(Some(OverlayRender::Volume)), 2);
        assert_eq!(render_code(Some(OverlayRender::Isosurfaces)), 3);
        assert!(VOLUME_FRAGMENT.contains("u_overlay_render == 3"));
        assert_eq!(OVERLAY_LUT_BYTES, 256 * 4);
        assert_eq!((OVERLAY_UNIT, OVERLAY_LUT_UNIT), (2, 3));
        for line in [
            "uniform sampler3D u_overlay;",
            "uniform sampler2D u_overlay_lut;",
            "uniform int u_overlay_render;",
            "uniform mat4 u_overlay_world_to_tex;",
            "uniform vec2 u_overlay_window;",
            "uniform float u_overlay_threshold;",
            "uniform float u_overlay_opacity;",
            "uniform float u_overlay_density;",
            // The footprint test, the oracle's round(t × 255) and one table
            // fetch per sample.
            "all(greaterThanEqual(q, vec3(0.0))) && all(lessThanEqual(q, vec3(1.0)))",
            "texelFetch(u_overlay_lut, ivec2(int(floor(t * 255.0 + 0.5)), 0), 0)",
            "if (u_overlay_render == 1",
            "if (u_overlay_render == 2",
            // Step 1 bis: the overlay's exit (`OverlayBox::exit`); step 4 bis: a « MIP »
            // ray stops past it once the CT is opaque, or once the colour is saturated.
            "overlay_exit = min(overlay_exit, max(a, b));",
            "if (overlay_enter > overlay_exit) overlay_exit = -HUGE;",
            "if (!sampled && t > overlay_exit) break;",
            "if (peak_hit && peak > u_overlay_window.x && peak >= u_overlay_window.y) break;",
        ] {
            assert!(VOLUME_FRAGMENT.contains(line), "{line}");
        }
        assert_eq!(
            VOLUME_FRAGMENT.matches("texelFetch(u_overlay_lut").count(),
            1
        );
        // Every step « bis » of the oracle has its block.
        for step in [
            "Step 1 bis",
            "Step 3 bis",
            "Step 4 bis",
            "Step 5 bis",
            "Step 6 bis",
        ] {
            assert!(VOLUME_FRAGMENT.contains(step), "{step}");
        }
    }

    /// The native grid of `volume` (what `mask::native_grid` gives for its stack).
    fn native_of(volume: &Volume) -> NativeGrid {
        NativeGrid {
            dims: [volume.cols, volume.rows, volume.slices],
            origin: volume.origin,
            axes: [volume.row_cosines, volume.col_cosines, volume.normal],
            spacing: [volume.col_spacing, volume.row_spacing, volume.slice_spacing],
        }
    }

    /// Patient point of continuous mask indices `at` of `grid`.
    fn mask_point(grid: &MaskGrid, at: [f64; 3]) -> Vec3 {
        (0..3).fold(grid.origin, |p, a| {
            p + grid.axes[a].scale(at[a] * grid.spacing[a])
        })
    }

    /// Grids of the oblique (left-handed, anisotropic) volume: whole or a
    /// box of it, native or reduced (incomplete edge blocks).
    fn oblique_grids() -> Vec<MaskGrid> {
        let vol = oblique(|_| 0.0);
        let native = native_of(&vol);
        let whole = native.whole().unwrap();
        let part = IndexBox {
            lo: [2, 1, 1],
            hi: [5, 3, 2],
        };
        [
            (whole, [1, 1, 1]),
            (whole, [2, 2, 3]),
            (part, [1, 1, 1]),
            (part, [3, 1, 2]),
        ]
        .into_iter()
        .map(|(bounds, factors)| MaskGrid::new(&native, &bounds, factors))
        .collect()
    }

    #[test]
    fn mask_world_to_tex_is_the_oracles_index() {
        for grid in oblique_grids() {
            let m = mask_world_to_tex(&grid);
            assert_eq!(
                m[3..16].iter().step_by(4).copied().collect::<Vec<_>>(),
                [0.0, 0.0, 0.0, 1.0]
            );
            let n = grid.dims.map(|d| d as f64);
            // The grid's centres: (index + ½) / n.
            let last = n.map(|d| d - 1.0);
            for at in [[0.0; 3], last, [1.0, 0.0, last[2]], [last[0], 1.0, 0.0]] {
                let p = mask_point(&grid, at);
                let index = grid.world_to_index(p);
                let tex = mat4_apply(&m, p);
                for a in 0..3 {
                    assert!((index[a] - at[a]).abs() < 1e-9, "{grid:?} {at:?}");
                    let expected = (at[a] + 0.5) / n[a];
                    assert!((tex[a] - expected).abs() < 1e-5, "{grid:?} {at:?}: {tex:?}");
                }
            }
            // Any point: the oracle's continuous indices (`world_to_index`).
            for p in [v(0.0, 0.0, 0.0), v(3.7, 51.2, 893.4), v(-12.0, 40.0, 900.0)] {
                let index = grid.world_to_index(p);
                let tex = mat4_apply(&m, p);
                for a in 0..3 {
                    let expected = (index[a] + 0.5) / n[a];
                    assert!((tex[a] - expected).abs() < 1e-5, "{grid:?} {p:?}: {tex:?}");
                }
            }
            // The footprint [−½, n − ½] is the unit cube: the shader's test.
            for corner in 0..8 {
                let at: [f64; 3] = std::array::from_fn(|a| {
                    if corner >> a & 1 == 1 {
                        n[a] - 0.5
                    } else {
                        -0.5
                    }
                });
                let tex = mat4_apply(&m, mask_point(&grid, at));
                for (a, t) in tex.into_iter().enumerate() {
                    let expected = f64::from(corner >> a & 1 == 1);
                    assert!((t - expected).abs() < 1e-5, "{grid:?} corner {corner}: {t}");
                }
            }
        }
    }

    #[test]
    fn mask_voxel_lps_matches_the_oracle_gradient() {
        // A coverage linear in the mask indices (10, 15, 25 per voxel, exact in
        // u8): its centred differences one mask voxel apart (`MaskVolume::sample`,
        // as `MaskVolume::gradient` takes them), through u_mask_voxel_lps, give the
        // oracle's gradient Σ axis_i × d_i / (2 × spacing_i) per mm.
        let slope = [10.0, 15.0, 25.0];
        for grid in oblique_grids() {
            let [cols, rows, slices] = grid.dims;
            let mut texels = vec![0u8; cols * rows * slices * 4];
            for k in 0..slices {
                for j in 0..rows {
                    for i in 0..cols {
                        let value =
                            20.0 + slope[0] * i as f64 + slope[1] * j as f64 + slope[2] * k as f64;
                        assert!(value <= 255.0);
                        texels[((k * rows + j) * cols + i) * 4 + 2] = value as u8;
                    }
                }
            }
            let mask = mask_from_texels(grid, &texels);
            let m: Vec<f64> = mask_voxel_lps(&grid)
                .iter()
                .map(|&x| f64::from(x))
                .collect();
            // The middle of the grid: a voxel from the edges along the axes of
            // at least 3 voxels (where centred differences of a clamped field
            // are linear).
            let at: [f64; 3] = std::array::from_fn(|a| (grid.dims[a] as f64 - 1.0) / 2.0);
            let difference: [f64; 3] = std::array::from_fn(|a| {
                let (mut ahead, mut behind) = (at, at);
                ahead[a] += 1.0;
                behind[a] -= 1.0;
                f64::from(mask.sample(ahead)[2]) - f64::from(mask.sample(behind)[2])
            });
            let g: [f64; 3] =
                std::array::from_fn(|r| (0..3).map(|i| m[i * 3 + r] * difference[i]).sum());
            let oracle = (0..3).fold(v(0.0, 0.0, 0.0), |acc, a| {
                acc + grid.axes[a].scale(difference[a] / (2.0 * grid.spacing[a]))
            });
            for (got, want) in g.into_iter().zip([oracle.x, oracle.y, oracle.z]) {
                assert!((got - want).abs() < 1e-5, "{grid:?}: {g:?} vs {oracle:?}");
            }
            // Where the field is linear along an axis, the analytic slope.
            for a in 0..3 {
                if grid.dims[a] >= 3 {
                    let expected = 2.0 * slope[a] / 255.0;
                    assert!((difference[a] - expected).abs() < 1e-4, "{grid:?} axis {a}");
                }
            }
        }
    }

    /// `upload_chunks` as it was with half floats only (2 bytes a texel).
    fn half_float_chunks(dims: [usize; 3], max_bytes: u64) -> Vec<UploadChunk> {
        let [cols, rows, slices] = dims;
        if cols == 0 || rows == 0 || slices == 0 {
            return Vec::new();
        }
        let row_bytes = cols as u64 * 2;
        let slice_bytes = row_bytes.saturating_mul(rows as u64);
        let mut chunks = Vec::new();
        if slice_bytes <= max_bytes {
            let per = usize::try_from(max_bytes / slice_bytes).map_or(slices, |n| n.max(1));
            for start in (0..slices).step_by(per) {
                chunks.push(UploadChunk {
                    slices: start..(start + per).min(slices),
                    rows: 0..rows,
                });
            }
        } else {
            let per = usize::try_from(max_bytes / row_bytes).map_or(rows, |n| n.max(1));
            for slice in 0..slices {
                for start in (0..rows).step_by(per) {
                    chunks.push(UploadChunk {
                        slices: slice..slice + 1,
                        rows: start..(start + per).min(rows),
                    });
                }
            }
        }
        chunks
    }

    #[test]
    fn ct_chunks_are_unchanged() {
        for dims in [
            [512, 512, 600],
            [512, 512, 4],
            [256, 256, 64],
            [1024, 1024, 16],
            [2048, 2048, 16],
            [4096, 4096, 2],
            [3, 2, 1],
            [7, 5, 4],
            [0, 4, 4],
            [440, 440, 600],
        ] {
            for max in [2, 30, 200, UPLOAD_SLAB_BYTES] {
                assert_eq!(
                    upload_chunks(dims, max, 2),
                    half_float_chunks(dims, max),
                    "{dims:?} {max}"
                );
            }
        }
    }

    #[test]
    fn mask_chunks_are_whole_slices_within_2_mib() {
        let check = |dims: [usize; 3], expected: usize| {
            let chunks = upload_chunks(dims, UPLOAD_SLAB_BYTES, 4);
            assert_eq!(chunks.len(), expected, "{dims:?}");
            assert_eq!(mask_slice_chunks(dims, 0..dims[2]), chunks, "{dims:?}");
            let mut next = 0;
            for chunk in &chunks {
                assert!(
                    chunk.slices.len() == 1 || chunk.rows == (0..dims[1]),
                    "{chunk:?}"
                );
                let start = (chunk.slices.start * dims[1] + chunk.rows.start) * dims[0];
                let texels = chunk.slices.len() * chunk.rows.len() * dims[0];
                assert_eq!(start, next, "{dims:?} {chunk:?}");
                assert!(texels as u64 * 4 <= UPLOAD_SLAB_BYTES, "{chunk:?}");
                next = start + texels;
            }
            assert_eq!(next, dims.iter().product::<usize>());
        };
        // The seed's edited layer (256 KiB slices: 8 a slab) and structures.
        check([256, 256, 64], 8);
        check([223, 223, 64], 7);
        check([63, 63, 31], 1);
        check([42, 42, 8], 1);
        // 1 MiB slices: 2 a slab; 4 MiB slices: rows of one slice.
        check([512, 512, 300], 150);
        check([1024, 1024, 4], 8);
        assert!(upload_chunks([0, 4, 4], UPLOAD_SLAB_BYTES, 4).is_empty());
        // The slices changed by a stroke, slab by slab, clamped to the grid.
        let dims = [256, 256, 64];
        assert_eq!(
            mask_slice_chunks(dims, 30..31),
            [UploadChunk {
                slices: 30..31,
                rows: 0..256
            }]
        );
        assert_eq!(
            mask_slice_chunks(dims, 10..20),
            [
                UploadChunk {
                    slices: 10..18,
                    rows: 0..256
                },
                UploadChunk {
                    slices: 18..20,
                    rows: 0..256
                }
            ]
        );
        assert_eq!(
            mask_slice_chunks(dims, 60..70),
            [UploadChunk {
                slices: 60..64,
                rows: 0..256
            }]
        );
        assert!(mask_slice_chunks(dims, 70..80).is_empty());
        // The bytes of a chunk, slice by slice: whole slices, or rows of one.
        let grid = oblique_grids()[0];
        let [cols, rows, slices] = grid.dims;
        let texels: Vec<u8> = (0..cols * rows * slices * 4).map(|i| i as u8).collect();
        let mask = mask_from_texels(grid, &texels);
        assert!(holds_grid(&mask));
        let plane = cols * rows * 4;
        for k in 0..slices {
            assert_eq!(
                mask_slice_bytes(&mask, k),
                &texels[k * plane..(k + 1) * plane]
            );
        }
        assert!(mask_slice_bytes(&mask, slices).is_empty());
        let whole = UploadChunk {
            slices: 1..3,
            rows: 0..rows,
        };
        assert_eq!(
            mask_chunk_parts(&mask, &whole),
            [&texels[plane..2 * plane], &texels[2 * plane..3 * plane]]
        );
        let part = UploadChunk {
            slices: 2..3,
            rows: 1..3,
        };
        let start = 2 * plane + cols * 4;
        assert_eq!(
            mask_chunk_parts(&mask, &part),
            [&texels[start..start + 2 * cols * 4]]
        );
        // Texels that do not hold the grid: short parts, a refused mask.
        let short = mask_from_texels(grid, &texels[..texels.len() - 4]);
        assert!(!holds_grid(&short));
        assert!(mask_slice_bytes(&short, slices - 1).is_empty());
        let empty = mask_from_texels(sized([0, 3, 2]), &[]);
        assert!(!holds_grid(&empty));
        // The very masks (shared texels), not equal copies.
        assert!(same_texels(&mask, &mask.clone()));
        assert!(!same_texels(&mask, &mask_from_texels(grid, &texels)));
    }

    /// A grid of `dims` texels (geometry of no interest).
    fn sized(dims: [usize; 3]) -> MaskGrid {
        MaskGrid {
            dims,
            ..oblique_grids()[0]
        }
    }

    #[test]
    fn mask_textures_within_budget() {
        assert_eq!(MASK_TEXTURE_BUDGET_BYTES, 64 << 20);
        assert_eq!(MASK_TEXTURE_BUDGET_BYTES, MASK_BUDGET_TEXELS * 4);
        assert_eq!(MASK_UNIT, 5);
        // The seed's structures (3 323 679 texels).
        let seed = [[223, 223, 64], [63, 63, 31], [42, 42, 8], [22, 22, 8]];
        let grids: Vec<MaskGrid> = seed.iter().map(|&d| sized(d)).collect();
        assert_eq!(mask_texture_dims(&grids, 2048), Some(seed.to_vec()));
        assert_eq!(mask_texture_dims(&[], 2048), Some(Vec::new()));
        // Exactly 16 Mi texels (64 MiB), then one more.
        let full = sized([256, 256, 256]);
        assert_eq!(
            mask_texture_dims(&[full], 2048),
            Some(vec![[256, 256, 256]])
        );
        assert_eq!(mask_texture_dims(&[full, sized([1, 1, 1])], 2048), None);
        assert_eq!(
            mask_texture_dims(&[sized([256, 256, 128]), sized([256, 256, 129])], 2048),
            None
        );
        // A side over MAX_3D_TEXTURE_SIZE, an empty side, five textures, an
        // overflowing size.
        assert_eq!(mask_texture_dims(&[sized([223, 223, 64])], 222), None);
        assert_eq!(
            mask_texture_dims(&[sized([223, 223, 64])], 223),
            Some(vec![[223, 223, 64]])
        );
        assert_eq!(mask_texture_dims(&[sized([0, 223, 64])], 2048), None);
        assert_eq!(mask_texture_dims(&[sized([1, 1, 1]); 5], 2048), None);
        assert_eq!(
            mask_texture_dims(&[sized([usize::MAX, usize::MAX, 2])], usize::MAX),
            None
        );
    }

    fn object(texture: usize, channel: usize, alpha: f32, iso: f32) -> SurfaceObject {
        SurfaceObject {
            texture,
            channel,
            rgb: [255, 51, 0],
            alpha,
            iso,
            pickable: true,
        }
    }

    #[test]
    fn surface_uniforms_pack_objects() {
        let grids = oblique_grids();
        let grids = &grids[..3];
        let objects = [
            // Shown: texture 2 first, then texture 0 (the oracle's order).
            object(2, 3, 0.4, 0.5),
            object(0, 1, 1.5, 0.25),
            // Hidden or unusable: absent, exactly as in `SurfaceBox::new`.
            object(0, 0, 0.0, 0.5),
            object(0, 2, f32::NAN, 0.5),
            object(0, 2, 0.4, 0.0),
            object(0, 2, 0.4, 1.5),
            object(0, 2, 0.4, f32::NAN),
            object(0, 4, 0.4, 0.5),
            object(3, 0, 0.4, 0.5),
            // Shown, on texture 2 again.
            object(2, 0, 0.1, 1.0),
        ];
        let u = surface_uniforms(&objects, grids);
        assert_eq!(u.grids, grids);
        assert_eq!(u.textures, [2, 0]);
        assert_eq!(u.object_count, 3);
        let rgb = [1.0, 0.2, 0.0];
        assert_eq!(u.objects[..4], [rgb[0], rgb[1], rgb[2], 0.4]);
        // An opacity per traversal above 1 is 1, as in the oracle.
        assert_eq!(u.objects[4..8], [rgb[0], rgb[1], rgb[2], 1.0]);
        assert_eq!(u.objects[8..12], [rgb[0], rgb[1], rgb[2], 0.1]);
        assert!(u.objects[12..].iter().all(|&x| x == 0.0));
        // iso, texture read × 4 + channel.
        assert_eq!(u.object_iso[..6], [0.5, 3.0, 0.25, 5.0, 1.0, 0.0]);
        assert!(u.object_iso[6..].iter().all(|&x| x == 0.0));
        // The iso-levels of each channel read (texture read × 4 + channel),
        // NO_ISO on the others.
        let mut levels = [NO_ISO; 16];
        (levels[3], levels[5], levels[0]) = (0.5, 0.25, 1.0);
        assert_eq!((u.iso_min, u.iso_max), (levels, levels));
        const { assert!(NO_ISO > 1.0) };
        // Several objects on one channel: their lowest and highest levels.
        let shared = [
            object(1, 2, 0.4, 0.5),
            object(1, 2, 0.4, 0.25),
            object(1, 2, 0.4, 0.75),
            object(1, 3, 0.4, 0.5),
        ];
        let one = surface_uniforms(&shared, grids);
        assert_eq!((one.iso_min[2], one.iso_max[2]), (0.25, 0.75));
        assert_eq!((one.iso_min[3], one.iso_max[3]), (0.5, 0.5));
        let others = |iso: &[f32]| {
            iso.iter()
                .enumerate()
                .all(|(c, &x)| c == 2 || c == 3 || x == NO_ISO)
        };
        assert!(others(&one.iso_min) && others(&one.iso_max));
        // The grids of the textures read, in that order.
        assert_eq!(u.world_to_tex[..16], mask_world_to_tex(&grids[2]));
        assert_eq!(u.world_to_tex[16..32], mask_world_to_tex(&grids[0]));
        assert!(u.world_to_tex[32..].iter().all(|&x| x == 0.0));
        assert_eq!(u.voxel_lps[..9], mask_voxel_lps(&grids[2]));
        assert_eq!(u.voxel_lps[9..18], mask_voxel_lps(&grids[0]));
        // Nothing shown: every « ter » block of the surfaces skipped.
        let hidden = surface_uniforms(&[object(0, 0, 0.0, 0.5)], grids);
        assert_eq!((hidden.object_count, hidden.textures.len()), (0, 0));
        assert_eq!(surface_uniforms(&[], &[]).object_count, 0);
        // A grid of no texel or of a spacing that is not a positive number.
        let mut flat = grids[0];
        flat.spacing[1] = 0.0;
        let mut empty = grids[0];
        empty.dims[2] = 0;
        let u = surface_uniforms(
            &[object(0, 0, 0.4, 0.5), object(1, 0, 0.4, 0.5)],
            &[flat, empty],
        );
        assert_eq!(u.object_count, 0);
        // At most MAX_SURFACES objects (four channels of four textures).
        let many: Vec<SurfaceObject> = (0..20).map(|i| object(i % 3, i % 4, 0.4, 0.5)).collect();
        let u = surface_uniforms(&many, grids);
        assert_eq!(u.object_count, MAX_SURFACES);
        assert_eq!(MAX_SURFACES, 16);
    }

    /// The shader's test of four channels at a time (step 4 ter, `possible`):
    /// the bits (texture read × 4 + channel) of the channels on which an object
    /// may cross between the coverages `before` and `now` of two samples.
    fn possible_crossings(u: &SurfaceUniforms, before: &[f32; 16], now: &[f32; 16]) -> u32 {
        let below = |m: &[f32; 16], iso: &[f32; 16]| {
            (0..16)
                .filter(|&c| m[c] < iso[c])
                .fold(0u32, |bits, c| bits | 1 << c)
        };
        let (below_min, below_max) = (below(now, &u.iso_min), below(now, &u.iso_max));
        let (min_before, max_before) = (below(before, &u.iso_min), below(before, &u.iso_max));
        (below_max | max_before) & !(below_min & min_before)
    }

    #[test]
    fn channel_test_finds_every_crossing() {
        let grids = oblique_grids();
        let mut s = 2024u64;
        let mut next = |n: u64| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (s >> 33) % n
        };
        let mut skipped = 0;
        for round in 0..400 {
            // Up to 16 objects, often several on one channel, iso-levels of
            // the seed (½), of fractional layers and at the ends of ]0, 1].
            let count = 1 + next(16) as usize;
            let objects: Vec<SurfaceObject> = (0..count)
                .map(|_| {
                    let iso = match next(4) {
                        0 => 0.5,
                        1 => 1.0,
                        2 => 1.0 / 255.0,
                        _ => (1 + next(255)) as f32 / 255.0 - 0.001,
                    };
                    object(
                        next(4) as usize,
                        next(if round % 2 == 0 { 4 } else { 2 }) as usize,
                        0.4,
                        iso,
                    )
                })
                .collect();
            let u = surface_uniforms(&objects, &grids);
            let shown = &u.object_iso[..2 * u.object_count];
            let codes: Vec<usize> = shown.chunks(2).map(|o| o[1] as usize).collect();
            for _ in 0..200 {
                // Coverages of two samples: texels k / 255 (0 outside the footprint).
                let coverage = |next: &mut dyn FnMut(u64) -> u64| -> [f32; 16] {
                    std::array::from_fn(|_| match next(3) {
                        0 => 0.0,
                        1 => 1.0,
                        _ => next(256) as f32 / 255.0,
                    })
                };
                let before = coverage(&mut next);
                let now = coverage(&mut next);
                let possible = possible_crossings(&u, &before, &now);
                // The oracle's rule, object by object: (m(k − 1) < iso) ≠ (m(k) < iso).
                let mut crossed = 0u32;
                for o in shown.chunks(2) {
                    let (iso, c) = (o[0], o[1] as usize);
                    if (before[c] < iso) != (now[c] < iso) {
                        crossed |= 1 << c;
                    }
                }
                // Every crossing has its bit; never a bit on a channel without an object.
                assert_eq!(crossed & !possible, 0, "{objects:?} {before:?} {now:?}");
                for c in 0..16 {
                    let objects_on = codes.iter().filter(|&&code| code == c).count();
                    if objects_on == 0 {
                        assert_eq!(possible & 1 << c, 0, "{c}");
                    }
                    // One object on the channel: the bit is its crossing, exactly.
                    if objects_on == 1 {
                        assert_eq!(possible & 1 << c, crossed & 1 << c, "{c}");
                    }
                    if objects_on > 1 && possible & !crossed & 1 << c != 0 {
                        skipped += 1;
                    }
                }
            }
        }
        // Several objects on one channel: a bit may be set without a crossing
        // (the objects are then tested one by one), and is, sometimes.
        assert!(skipped > 0);
    }

    #[test]
    fn level_uniforms_are_scaled() {
        let level = |value: f64, rgb: [u8; 3]| IsoLevel { value, rgb };
        let params = OverlayParams {
            render: OverlayRender::Isosurfaces,
            lut: vec![255; OVERLAY_LUT_BYTES],
            lower: 6.0,
            upper: 66.0,
            threshold: 6.0,
            opacity: 0.8,
            density: 0.5,
            levels: vec![
                level(60.0, [255, 0, 0]),
                level(f64::NAN, [1, 2, 3]),
                level(64.2, [255, 0, 255]),
                level(30.0, [0, 0, 255]),
                level(57.0, [255, 128, 0]),
                level(54.0, [255, 255, 0]),
                level(48.0, [0, 255, 0]),
                level(42.0, [0, 255, 255]),
                level(18.0, [128, 0, 255]),
                level(6.0, [51, 102, 153]),
            ],
        };
        let (levels, count, alpha) = overlay_level_uniforms(&params, 66.0);
        // The oracle's shells: finite, from the highest, the MAX_ISOSURFACES highest.
        assert_eq!(count, 8);
        assert_eq!(MAX_ISOSURFACES, 8);
        assert_eq!(alpha, 0.4);
        assert_eq!(alpha, params.shell_alpha());
        let expected = params.shell_levels();
        assert_eq!(expected.len(), 8);
        for (i, l) in expected.iter().enumerate() {
            let [r, g, b] = l.rgb.map(|c| f32::from(c) / 255.0);
            assert_eq!(
                levels[i * 4..i * 4 + 4],
                [(l.value / 66.0) as f32, r, g, b],
                "{i}"
            );
        }
        assert_eq!(levels[..4], [(64.2 / 66.0) as f32, 1.0, 0.0, 1.0]);
        assert_eq!(levels[28], (18.0 / 66.0) as f32);
        // Four levels a vec4 for the shader's first test, HUGE past them.
        let quads = shell_level_quads(&levels, count);
        assert_eq!(quads, std::array::from_fn(|l| levels[4 * l]));
        let quads = shell_level_quads(&levels, 3);
        assert_eq!(quads[..3], [levels[0], levels[4], levels[8]]);
        assert!(quads[3..].iter().all(|&x| x == SHADER_HUGE));
        // Above the largest finite half float (the texels), the shader's HUGE.
        const { assert!(SHADER_HUGE > 65504.0) };
        assert_eq!(SHADER_HUGE, 3.0e38);
        // A scale that is not a positive number divides by 1.
        let (levels, ..) = overlay_level_uniforms(&params, f32::NAN);
        assert_eq!(levels[0], 64.2f64 as f32);
        // Other renders, or a transparent dose: no shell.
        for other in [
            OverlayParams {
                render: OverlayRender::Mip,
                ..params.clone()
            },
            OverlayParams {
                opacity: 0.0,
                ..params.clone()
            },
            OverlayParams {
                opacity: f64::NAN,
                ..params.clone()
            },
        ] {
            let (levels, count, _) = overlay_level_uniforms(&other, 66.0);
            assert_eq!(count, 0);
            assert!(levels.iter().all(|&x| x == 0.0));
        }
    }

    #[test]
    fn overlay_voxel_lps_scales_the_gradient() {
        // A linear field in the texture of a reduced overlay, divided by its
        // scale: centred differences one texel apart, through
        // u_overlay_voxel_lps, give the field's gradient in modality values
        // per mm (the oracle's `shell_light`, one voxel of its grid apart).
        let gradient = v(3.0, -7.0, 11.0);
        let field = |p: Vec3| (p - v(-12.0, 40.0, 900.0)).dot(gradient) as f32;
        let scale = 250.0f32;
        // Oblique, left-handed, of whole blocks (block means of a linear field
        // are its values at their middles).
        let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
        let row = v(c, s, 0.0);
        let col = v(-s, c, 0.0).scale(0.8) + v(0.0, 0.0, -0.6);
        let (stack, frames) = stack_frames(
            (8, 6, 6),
            [1.5, 0.75],
            [row.x, row.y, row.z, col.x, col.y, col.z],
            v(-12.0, 40.0, 900.0),
            row.cross(col).scale(-2.5),
            field,
        );
        let refs: Vec<&[f32]> = frames.iter().map(Vec::as_slice).collect();
        let native = Volume::from_stack(&stack, &refs, 1 << 30).unwrap();
        for factors in [[1, 1, 1], [2, 2, 2], [2, 1, 2]] {
            let mut builder = VolumeBuilder::reduced(&stack, 1 << 30, factors).unwrap();
            for (k, frame) in frames.iter().enumerate() {
                assert!(builder.insert(k, frame));
            }
            let reduced = builder.finish().unwrap();
            let m: Vec<f64> = overlay_voxel_lps(&native, factors, scale)
                .unwrap()
                .iter()
                .map(|&x| f64::from(x))
                .collect();
            // The middle of the reduced grid, a voxel from its edges.
            let n = [reduced.cols, reduced.rows, reduced.slices].map(|x| x as f64);
            let at = ((n[0] - 1.0) / 2.0, (n[1] - 1.0) / 2.0, (n[2] - 1.0) / 2.0);
            let sample = |d: [f64; 3]| {
                f64::from(reduced.sample_index((at.0 + d[0], at.1 + d[1], at.2 + d[2])))
                    / f64::from(scale)
            };
            let difference: [f64; 3] = std::array::from_fn(|i| {
                let mut e = [0.0; 3];
                e[i] = 1.0;
                sample(e) - sample(e.map(|x| -x))
            });
            let g: [f64; 3] =
                std::array::from_fn(|r| (0..3).map(|i| m[i * 3 + r] * difference[i]).sum());
            for (got, want) in g.into_iter().zip([gradient.x, gradient.y, gradient.z]) {
                assert!((got - want).abs() < 1e-2, "{factors:?} {g:?}");
            }
        }
        assert_eq!(overlay_voxel_lps(&oblique(field), [0, 1, 1], 1.0), None);
        // A bad scale is 1: the CT's matrix without a reduction.
        let vol = oblique(field);
        assert_eq!(
            overlay_voxel_lps(&vol, [1, 1, 1], 0.0),
            Some(voxel_lps(&vol))
        );
    }

    #[test]
    fn surface_blocks_are_in_the_shader() {
        for line in [
            "uniform sampler3D u_mask0;",
            "uniform sampler3D u_mask1;",
            "uniform sampler3D u_mask2;",
            "uniform sampler3D u_mask3;",
            "uniform int u_mask_count;",
            "uniform mat4 u_mask_world_to_tex[4];",
            "uniform mat3 u_mask_voxel_lps[4];",
            "uniform int u_object_count;",
            "uniform vec4 u_object[16];",
            "uniform vec2 u_object_iso[16];",
            "uniform vec4 u_channel_iso_min[4];",
            "uniform vec4 u_channel_iso_max[4];",
            "uniform vec4 u_overlay_shell_levels[2];",
            // shell_level_quads pads with the shader's HUGE.
            "const float HUGE = 3.0e38;",
            "uniform vec4 u_overlay_levels[8];",
            "uniform int u_overlay_level_count;",
            "uniform float u_overlay_shell_alpha;",
            "uniform mat3 u_overlay_voxel_lps;",
            "const int MAX_SURFACES = 16;",
            "const int MAX_ISOSURFACES = 8;",
            "const int MAX_CROSSINGS = 24;",
            "const float MIN_COVERAGE_GRADIENT = 1e-6;",
            // Lit from the observer along the ray, never u_toward.
            "vec3 toward = -direction;",
            // Step 6 ter on a MIP / MinIP CT, before the blend of step 6 bis.
            "if (u_mode != 0) base = shells + (1.0 - shells_alpha) * base;",
        ] {
            assert!(VOLUME_FRAGMENT.contains(line), "{line}");
        }
        // The surfaces' lighting is the oracle's.
        let s = oxideviewer_core::vrt::SURFACE_SHADING;
        let shading = format!(
            "const vec3 SURFACE_SHADING = vec3({:?}, {:?}, {:?});",
            s.ambient, s.diffuse, s.specular
        );
        assert!(VOLUME_FRAGMENT.contains(&shading), "{shading}");
        let shininess = format!("const float SURFACE_SHININESS = {:?};", s.shininess);
        assert!(VOLUME_FRAGMENT.contains(&shininess), "{shininess}");
        assert!(s.enabled);
        assert_eq!(MAX_CROSSINGS, MAX_SURFACES + MAX_ISOSURFACES);
        // Every step « ter » of the oracle has its block.
        for step in [
            "Step 1 ter",
            "Step 3 ter",
            "Step 4 ter",
            "Step 5 ter",
            "Step 6 ter",
        ] {
            assert!(VOLUME_FRAGMENT.contains(step), "{step}");
        }
        // No sampler array: GLSL ES 3.00 indexes them by constants only.
        assert!(!VOLUME_FRAGMENT.contains("sampler3D u_mask["));
    }

    #[test]
    fn camera_uniforms_of_both_projections() {
        let f32s = |v: Vec3| [v.x as f32, v.y as f32, v.z as f32];
        // View A: orthographic, the uniforms of before, no eye.
        let vol = oblique(|_| 0.0);
        let a = Camera3D::view(View::Anterior, &vol, (512.0, 512.0));
        assert_eq!(a.eye, None);
        assert_eq!(
            camera_uniforms(&a),
            CameraUniforms {
                target: f32s(a.target),
                right: f32s(a.rotation[0]),
                up: f32s(a.rotation[1]),
                toward: f32s(a.rotation[2]),
                scale: a.scale as f32,
                perspective: 0,
                eye: [0.0; 3],
            }
        );
        // The beam's-eye view of the seed's « AP »: from its source, the rows of view A,
        // 2.56 px/mm on 512².
        let plan = crate::plans::tests::seed_plan();
        let frame = beam_frame(&plan, &plan.beams[0], 0).unwrap();
        let bev = Camera3D::beam_eye(&frame, 100.0, (512.0, 512.0));
        let u = camera_uniforms(&bev);
        assert_eq!(u.perspective, 1);
        let near = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= 1e-4);
        assert!(near(u.eye, [0.0, -1000.0, 64.0]), "{:?}", u.eye);
        assert!(near(u.target, [0.0, 0.0, 64.0]), "{:?}", u.target);
        let rows = Camera3D::view(View::Anterior, &vol, (512.0, 512.0)).rotation;
        for (got, want) in [u.right, u.up, u.toward].into_iter().zip(rows) {
            assert!(near(got, f32s(want)), "{got:?} ≠ {want:?}");
        }
        assert!((u.scale - 2.56).abs() <= 1e-6, "{}", u.scale);
        assert_eq!(
            (u.target, u.right, u.up, u.toward, u.scale),
            (
                f32s(bev.target),
                f32s(bev.rotation[0]),
                f32s(bev.rotation[1]),
                f32s(bev.rotation[2]),
                bev.scale as f32
            )
        );
    }

    #[test]
    fn perspective_blocks_are_in_the_shader() {
        for line in [
            "uniform int u_perspective;",
            "uniform vec3 u_eye;",
            // Step 1 quater: from the eye, through the point of the image plane.
            "direction = normalize(origin - u_eye);",
            "origin = u_eye;",
            "vec3 toward = -direction;",
            "if (u_perspective == 1) t_in = max(t_in, 0.0);",
            // The CT is lit along the ray, as the crossings.
            "vec3 shade(vec3 p, vec3 c, vec3 toward) {",
            "c = shade(p, c, toward);",
        ] {
            assert!(VOLUME_FRAGMENT.contains(line), "{line}");
        }
        assert!(VOLUME_FRAGMENT.contains("Step 1 quater"));
        // Nothing but step 1 reads u_toward: the lighting follows each ray.
        assert_eq!(VOLUME_FRAGMENT.matches("u_toward;").count(), 2);
        assert!(!VOLUME_FRAGMENT.contains("dot(normal, u_toward)"));
        // The near bound is clamped after the slabs, before the empty test.
        let clamp = VOLUME_FRAGMENT
            .find("if (u_perspective == 1) t_in = max(t_in, 0.0);")
            .unwrap();
        let slabs = VOLUME_FRAGMENT
            .find("t_out = min(t_out, max(a, b));")
            .unwrap();
        let empty = VOLUME_FRAGMENT.find("|| t_in >= t_out) return;").unwrap();
        assert!(slabs < clamp && clamp < empty);
    }

    #[test]
    fn drr_blocks_are_in_the_shader() {
        for line in [
            "uniform float u_drr_shift;",
            // Step 5 quater: transfer::drr_weight, NaN ignored.
            "if (isnan(hu)) return 0.0;",
            "return max(1.0 + (hu - u_drr_shift) / 1000.0, 0.0);",
            // The maximum as the MIP's, the path length summed, no early stop.
            "bool maximum = u_mode == 1 || u_mode == 3;",
            "if (u_mode == 3) path += drr_weight(hu) * u_step_mm;",
            // Step 6 quater: the window of the path length.
            "base = vec3(clamp(voi(u_mode == 3 ? path : extreme), 0.0, 1.0));",
            // Steps 5 ter and 6 ter as on a MIP.
            "if (u_mode != 0) base = shells + (1.0 - shells_alpha) * base;",
        ] {
            assert!(VOLUME_FRAGMENT.contains(line), "{line}");
        }
        for step in ["Step 5 quater", "Step 6 quater"] {
            assert!(VOLUME_FRAGMENT.contains(step), "{step}");
        }
        assert_eq!(mode_code(Mode::Drr), 3);
    }
}
