//! Whole-slide microscopy (SM): the pyramid of tiled resolution levels of a
//! slide, and the view computations that choose a level and its visible
//! tiles.
//!
//! Working frame: pixels of the base (finest) level's total pixel matrix,
//! `(c, r)` covering `[c, c + 1) × [r, r + 1)`. Pixels are always square
//! (user decision): the spacing is only used for the scale bar.

use dicom_dictionary_std::tags;

use crate::camera::{Camera2D, ScaleLimits};
use crate::json::DicomItem;
use crate::study::InstanceMeta;

/// VL Whole Slide Microscopy Image Storage.
pub const VL_WSI_SOP_CLASS: &str = "1.2.840.10008.5.1.4.1.1.77.1.6";

/// Whether the series' instances are a whole slide: the WSI SOP class, or
/// modality SM with a total pixel matrix.
pub fn is_slide(instances: &[InstanceMeta]) -> bool {
    instances.iter().any(|m| {
        m.sop_class_uid == VL_WSI_SOP_CLASS
            || (m.raw.str(tags::MODALITY).as_deref() == Some("SM")
                && m.raw.u32(tags::TOTAL_PIXEL_MATRIX_COLUMNS).is_some()
                && m.raw.u32(tags::TOTAL_PIXEL_MATRIX_ROWS).is_some())
    })
}

/// Where a tile is stored: index in the instances given to
/// `Pyramid::from_instances`, and 1-based frame number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileRef {
    pub instance: usize,
    pub frame: u32,
}

/// Part of a level covered by a tile, in pixels of that level, clipped to
/// its total pixel matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// One resolution level: a grid of tiles, some possibly not stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    /// Base width / level width: chooses the level for a scale.
    pub downsample: f64,
    /// (base width / width, base height / height): places the tiles. Level
    /// sizes are rounded, so the two factors differ slightly.
    pub scale_xy: (f64, f64),
    grid: Vec<Option<TileRef>>,
    first_id: usize,
}

impl Level {
    pub fn tiles_across(&self) -> u32 {
        self.width.div_ceil(self.tile_width)
    }

    pub fn tiles_down(&self) -> u32 {
        self.height.div_ceil(self.tile_height)
    }

    /// Tiles of the grid, stored or not, as the matrix declares them.
    fn tile_total(&self) -> u64 {
        u64::from(self.tiles_across()) * u64::from(self.tiles_down())
    }

    /// Length of `grid`. Levels are only built below `MAX_TILES`, so this
    /// saturates only for a level that `from_instances` refuses.
    fn grid_len(&self) -> usize {
        usize::try_from(self.tile_total()).unwrap_or(usize::MAX)
    }

    fn slot(&self, col: u32, row: u32) -> Option<usize> {
        (col < self.tiles_across() && row < self.tiles_down())
            .then(|| row as usize * self.tiles_across() as usize + col as usize)
    }

    /// Where tile `(col, row)` is stored, `None` if it is not.
    pub fn tile(&self, col: u32, row: u32) -> Option<TileRef> {
        self.grid.get(self.slot(col, row)?).copied().flatten()
    }

    /// Valid part of tile `(col, row)`: edge tiles are cut at the matrix.
    pub fn tile_rect(&self, col: u32, row: u32) -> TileRect {
        let (x, y) = (col * self.tile_width, row * self.tile_height);
        TileRect {
            x,
            y,
            width: self.tile_width.min(self.width.saturating_sub(x)),
            height: self.tile_height.min(self.height.saturating_sub(y)),
        }
    }

    /// Origin and size of the valid part of tile `(col, row)` in base
    /// pixels.
    pub fn base_rect(&self, col: u32, row: u32) -> ((f64, f64), (f64, f64)) {
        let r = self.tile_rect(col, row);
        let (sx, sy) = self.scale_xy;
        (
            (f64::from(r.x) * sx, f64::from(r.y) * sy),
            (f64::from(r.width) * sx, f64::from(r.height) * sy),
        )
    }
}

/// Tiles of one level at most (16 M; the largest real slides have well
/// under a million). A level declaring more is refused rather than sized
/// for: its grid is one slot per tile, stored or not.
pub const MAX_TILES: u64 = 1 << 24;

/// Why a slide cannot be shown.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum WsiError {
    #[error("lame sans niveau d'image affichable")]
    NoLevels,
    /// Instances (indices) whose frames have no position: no per-frame
    /// position and not TILED_FULL.
    #[error("lame non prise en charge (positions des tuiles absentes)")]
    MissingPositions(Vec<usize>),
    /// A level of more than [`MAX_TILES`] tiles.
    #[error("lame non prise en charge (niveau de {across} × {down} tuiles)")]
    TooManyTiles { across: u32, down: u32 },
}

/// The tiled levels of a slide, finest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Pyramid {
    pub levels: Vec<Level>,
    /// Pixel spacing of the base level in mm, when it is plausible.
    pub spacing_mm: Option<f64>,
    /// Colour of the absent pixels (sRGB): unstored tiles and around the
    /// slide.
    pub background: [u8; 3],
}

/// `ImageType` value 3 of the images that make up the pyramid.
fn is_pyramid_image(meta: &InstanceMeta) -> bool {
    let image_type = meta.raw.strings(tags::IMAGE_TYPE);
    match image_type.get(2).map(|s| s.trim().to_ascii_uppercase()) {
        None => true,
        Some(flavor) => flavor == "VOLUME" || flavor == "THUMBNAIL",
    }
}

/// Pixel spacing (row, column) in mm: shared functional groups, else the
/// top-level attribute.
fn pixel_spacing(meta: &InstanceMeta) -> Option<(f64, f64)> {
    let shared = meta
        .raw
        .items(tags::SHARED_FUNCTIONAL_GROUPS_SEQUENCE)
        .next()
        .and_then(|g| g.items(tags::PIXEL_MEASURES_SEQUENCE).next())
        .map(|m| m.f64s(tags::PIXEL_SPACING))
        .filter(|s| s.len() >= 2);
    let spacing = shared.unwrap_or_else(|| meta.raw.f64s(tags::PIXEL_SPACING));
    (spacing.len() >= 2 && spacing[0] > 0.0 && spacing[1] > 0.0).then(|| (spacing[0], spacing[1]))
}

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(b.abs())
}

/// Spacing of the base level if believable: square pixels (within 5 %),
/// and not repeated unchanged on a level of another size (placeholder
/// values written by some converters).
fn reliable_spacing(levels: &[(Level, Option<(f64, f64)>)]) -> Option<f64> {
    let (_, base) = levels.first()?;
    let (row, col) = (*base)?;
    if (row - col).abs() > 0.05 * row.max(col) {
        return None;
    }
    let repeated = levels[1..]
        .iter()
        .filter_map(|(_, s)| *s)
        .any(|(r, c)| same(r, row) && same(c, col));
    (!repeated).then_some((row + col) / 2.0)
}

/// Converts a DICOM CIELab value (L 0..0xFFFF ↔ 0..100, a* and b*
/// 0..0xFFFF ↔ −128..+127) to sRGB. a* = b* = 0 encoded as `0` — strictly
/// −128, a cyan outside the gamut — is a frequent encoding of white
/// (`[65535, 0, 0]`) and is read as neutral.
pub fn absent_pixel_rgb(lab: [u16; 3]) -> [u8; 3] {
    let l = f64::from(lab[0]) / 65535.0 * 100.0;
    let (a, b) = if lab[1] == 0 && lab[2] == 0 {
        (0.0, 0.0)
    } else {
        (
            f64::from(lab[1]) / 65535.0 * 255.0 - 128.0,
            f64::from(lab[2]) / 65535.0 * 255.0 - 128.0,
        )
    };
    // CIELab → XYZ (D65).
    let fy = (l + 16.0) / 116.0;
    let (fx, fz) = (fy + a / 500.0, fy - b / 200.0);
    let finv = |t: f64| {
        if t > 6.0 / 29.0 {
            t * t * t
        } else {
            3.0 * (6.0f64 / 29.0).powi(2) * (t - 4.0 / 29.0)
        }
    };
    let (x, y, z) = (0.95047 * finv(fx), finv(fy), 1.08883 * finv(fz));
    // XYZ → linear sRGB → sRGB.
    let linear = [
        3.2404542 * x - 1.5371385 * y - 0.4985314 * z,
        -0.9692660 * x + 1.8760108 * y + 0.0415560 * z,
        0.0556434 * x - 0.2040259 * y + 1.0572252 * z,
    ];
    linear.map(|c| {
        let c = c.clamp(0.0, 1.0);
        let g = if c <= 0.0031308 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (g * 255.0).round().clamp(0.0, 255.0) as u8
    })
}

fn background(instances: &[InstanceMeta]) -> [u8; 3] {
    instances
        .iter()
        .find_map(|m| {
            let lab = m.raw.f64s(tags::RECOMMENDED_ABSENT_PIXEL_CIE_LAB_VALUE);
            (lab.len() >= 3).then(|| {
                let v = |i: usize| lab[i].clamp(0.0, 65535.0) as u16;
                absent_pixel_rgb([v(0), v(1), v(2)])
            })
        })
        .unwrap_or([255, 255, 255])
}

/// Grid positions `(col, row)` of the frames of `meta` (index = frame − 1;
/// `None` for a frame outside the grid), or `None` when the instance gives
/// no position.
fn frame_positions(meta: &InstanceMeta, level: &Level) -> Option<Vec<Option<(u32, u32)>>> {
    let frames = meta.pixel.as_ref()?.number_of_frames as usize;
    let (across, down) = (level.tiles_across(), level.tiles_down());
    let per_frame: Vec<DicomItem> = meta
        .raw
        .items(tags::PER_FRAME_FUNCTIONAL_GROUPS_SEQUENCE)
        .collect();
    if !per_frame.is_empty() {
        let positions: Vec<Option<(u32, u32)>> = per_frame
            .iter()
            .take(frames)
            .map(|item| {
                let pos = item.items(tags::PLANE_POSITION_SLIDE_SEQUENCE).next()?;
                let c = pos.f64(tags::COLUMN_POSITION_IN_TOTAL_IMAGE_PIXEL_MATRIX)?;
                let r = pos.f64(tags::ROW_POSITION_IN_TOTAL_IMAGE_PIXEL_MATRIX)?;
                if c < 1.0 || r < 1.0 {
                    return None;
                }
                let col = ((c - 1.0) / f64::from(level.tile_width)) as u32;
                let row = ((r - 1.0) / f64::from(level.tile_height)) as u32;
                (col < across && row < down).then_some((col, row))
            })
            .collect();
        if positions.iter().any(Option::is_some) {
            return Some(positions);
        }
    }
    let tiled_full = meta
        .raw
        .str(tags::DIMENSION_ORGANIZATION_TYPE)
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("TILED_FULL"));
    if tiled_full {
        // Tiles row by row, then focal planes, then optical paths: the
        // first `across × down` frames are the first plane of the first path.
        let offset = meta
            .raw
            .u32(tags::CONCATENATION_FRAME_OFFSET_NUMBER)
            .unwrap_or(0) as u64;
        let cells = u64::from(across) * u64::from(down);
        return Some(
            (0..frames as u64)
                .map(|f| {
                    let k = offset + f;
                    (k < cells).then(|| {
                        (
                            (k % u64::from(across)) as u32,
                            (k / u64::from(across)) as u32,
                        )
                    })
                })
                .collect(),
        );
    }
    // A single tile covering the whole matrix (e.g. a thumbnail).
    (frames == 1 && across == 1 && down == 1).then(|| vec![Some((0, 0))])
}

/// Instances of one level, before their tiles are placed.
struct Group {
    /// Total pixel matrix size.
    size: (u32, u32),
    tile: (u32, u32),
    /// Indices in the instances, in order of appearance.
    members: Vec<usize>,
}

impl Pyramid {
    /// Groups the VOLUME and THUMBNAIL images by total pixel matrix size
    /// into levels (LABEL and OVERVIEW are left out). The first frame seen at
    /// a position wins (first focal plane and optical path in practice).
    pub fn from_instances(instances: &[InstanceMeta]) -> Result<Pyramid, WsiError> {
        let mut groups: Vec<Group> = Vec::new();
        for (i, meta) in instances.iter().enumerate() {
            let (Some(pixel), Some(w), Some(h)) = (
                meta.pixel.as_ref(),
                meta.raw.u32(tags::TOTAL_PIXEL_MATRIX_COLUMNS),
                meta.raw.u32(tags::TOTAL_PIXEL_MATRIX_ROWS),
            ) else {
                continue;
            };
            if w == 0 || h == 0 || pixel.columns == 0 || pixel.rows == 0 || !is_pyramid_image(meta)
            {
                continue;
            }
            let tile = (u32::from(pixel.columns), u32::from(pixel.rows));
            match groups.iter_mut().find(|g| g.size == (w, h)) {
                Some(group) => group.members.push(i),
                None => groups.push(Group {
                    size: (w, h),
                    tile,
                    members: vec![i],
                }),
            }
        }
        groups.sort_by_key(|g| std::cmp::Reverse(g.size));
        let Some((base_w, base_h)) = groups.first().map(|g| g.size) else {
            return Err(WsiError::NoLevels);
        };

        let mut missing = Vec::new();
        let mut levels: Vec<(Level, Option<(f64, f64)>)> = Vec::new();
        for Group {
            size: (w, h),
            tile: (tw, th),
            members,
        } in groups
        {
            let mut level = Level {
                width: w,
                height: h,
                tile_width: tw,
                tile_height: th,
                downsample: f64::from(base_w) / f64::from(w),
                scale_xy: (
                    f64::from(base_w) / f64::from(w),
                    f64::from(base_h) / f64::from(h),
                ),
                grid: Vec::new(),
                first_id: 0,
            };
            if level.tile_total() > MAX_TILES {
                return Err(WsiError::TooManyTiles {
                    across: level.tiles_across(),
                    down: level.tiles_down(),
                });
            }
            level.grid = vec![None; level.grid_len()];
            for &i in &members {
                let meta = &instances[i];
                let pixel = meta.pixel.as_ref().expect("filtered above");
                if (u32::from(pixel.columns), u32::from(pixel.rows)) != (tw, th) {
                    // Another tile size within a level: not supported.
                    continue;
                }
                let Some(positions) = frame_positions(meta, &level) else {
                    missing.push(i);
                    continue;
                };
                for (f, pos) in positions.into_iter().enumerate() {
                    if let Some((col, row)) = pos
                        && let Some(slot) = level.slot(col, row)
                        && let Some(cell) = level.grid.get_mut(slot)
                        && cell.is_none()
                    {
                        *cell = Some(TileRef {
                            instance: i,
                            frame: f as u32 + 1,
                        });
                    }
                }
            }
            if level.grid.iter().any(Option::is_some) {
                let spacing = pixel_spacing(&instances[members[0]]);
                levels.push((level, spacing));
            }
        }
        if !missing.is_empty() {
            missing.sort_unstable();
            return Err(WsiError::MissingPositions(missing));
        }
        if levels.is_empty() {
            return Err(WsiError::NoLevels);
        }
        let spacing_mm = reliable_spacing(&levels);
        let mut first_id = 0;
        let levels = levels
            .into_iter()
            .map(|(mut level, _)| {
                level.first_id = first_id;
                first_id += level.grid_len();
                level
            })
            .collect();
        Ok(Pyramid {
            levels,
            spacing_mm,
            background: background(instances),
        })
    }

    /// Size of the base level's total pixel matrix.
    pub fn base_size(&self) -> (u32, u32) {
        let base = &self.levels[0];
        (base.width, base.height)
    }

    /// Index of the coarsest level.
    pub fn coarsest(&self) -> usize {
        self.levels.len() - 1
    }

    /// Number of tile identifiers (stored or not): ids are `0..tile_count()`.
    pub fn tile_count(&self) -> usize {
        self.levels.last().map_or(0, |l| l.first_id + l.grid_len())
    }

    /// Dense identifier of tile `(col, row)` of `level`, `None` when that
    /// tile is not stored.
    pub fn tile_id(&self, level: usize, col: u32, row: u32) -> Option<usize> {
        let l = self.levels.get(level)?;
        let slot = l.slot(col, row)?;
        l.grid.get(slot)?.map(|_| l.first_id + slot)
    }

    /// `(level, col, row)` of a tile identifier.
    pub fn locate(&self, id: usize) -> Option<(usize, u32, u32)> {
        let level = self
            .levels
            .iter()
            .rposition(|l| l.first_id <= id)
            .filter(|&i| id < self.levels[i].first_id + self.levels[i].grid_len())?;
        let l = &self.levels[level];
        let slot = id - l.first_id;
        let across = l.tiles_across() as usize;
        Some((level, (slot % across) as u32, (slot / across) as u32))
    }

    /// Where tile `id` is stored.
    pub fn tile_ref(&self, id: usize) -> Option<TileRef> {
        let (level, col, row) = self.locate(id)?;
        self.levels[level].tile(col, row)
    }

    /// Every stored tile of `level`.
    pub fn level_tiles(&self, level: usize) -> Vec<usize> {
        let Some(l) = self.levels.get(level) else {
            return Vec::new();
        };
        l.grid
            .iter()
            .enumerate()
            .filter(|(_, t)| t.is_some())
            .map(|(slot, _)| l.first_id + slot)
            .collect()
    }
}

// ---------------------------------------------------------------------------
// View computations. Camera scales are screen pixels per base pixel.

/// Zoom bounds of a slide in a view: down to half the whole-slide fit
/// (whatever the rotation), up to 4 screen pixels per base pixel.
pub fn slide_limits(base: (u32, u32), view: (f64, f64)) -> ScaleLimits {
    let (w, h) = (f64::from(base.0.max(1)), f64::from(base.1.max(1)));
    let fit = (view.0 / w)
        .min(view.1 / h)
        .min((view.0 / h).min(view.1 / w));
    ScaleLimits {
        min: (fit / 2.0).min(MAX_SLIDE_SCALE),
        max: MAX_SLIDE_SCALE,
    }
}

/// Largest zoom on a slide, in screen pixels per base pixel.
pub const MAX_SLIDE_SCALE: f64 = 4.0;

/// Magnification of level `l + 1` accepted when moving to it from level
/// `l`: none for a factor 2, up to 2 for a factor 4 (so that level `l` is
/// never shown reduced more than twice).
fn coarser_threshold(p: &Pyramid, l: usize) -> f64 {
    let r = p.levels[l + 1].downsample / p.levels[l].downsample;
    (r / 2.0).max(1.0)
}

/// Level a fresh view at `scale` shows: the coarsest whose resolution
/// still matches the screen (within `coarser_threshold`).
fn ideal_level(p: &Pyramid, scale: f64) -> usize {
    let mut l = 0;
    while l + 1 < p.levels.len() && p.levels[l + 1].downsample * scale <= coarser_threshold(p, l) {
        l += 1;
    }
    l
}

/// Level to show at `scale`, given the one shown so far: when zooming in,
/// the current level is kept while magnified by at most 25 % more than
/// allowed, so that the level does not flicker at a boundary.
pub fn level_for_scale(p: &Pyramid, scale: f64, current: Option<usize>) -> usize {
    let ideal = ideal_level(p, scale);
    match current {
        Some(c) if c > ideal && c < p.levels.len() => {
            let allowed = 1.25 * coarser_threshold(p, c - 1);
            if p.levels[c].downsample * scale <= allowed {
                c
            } else {
                ideal
            }
        }
        _ => ideal,
    }
}

/// Stored tiles of `level` seen in the view, plus `margin` tiles around,
/// closest to the centre of the view first.
pub fn visible_tiles(
    p: &Pyramid,
    level: usize,
    camera: &Camera2D,
    view: (f64, f64),
    margin: u32,
) -> Vec<usize> {
    let Some(l) = p.levels.get(level) else {
        return Vec::new();
    };
    let corners = [(0.0, 0.0), (view.0, 0.0), (0.0, view.1), (view.0, view.1)]
        .map(|s| camera.screen_to_image(s, view));
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (x, y) in corners {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    let (sx, sy) = l.scale_xy;
    let (tw, th) = (f64::from(l.tile_width), f64::from(l.tile_height));
    // Half-open ranges of tiles, clamped to the grid (a view far outside the
    // slide or a huge margin never iterates beyond it); a tile only touching
    // the edge is not seen.
    let range = |lo: f64, hi: f64, size: f64, count: u32| -> Option<(u32, u32)> {
        let count = f64::from(count);
        let first = ((lo / size).floor() - f64::from(margin)).clamp(0.0, count);
        let end = ((hi / size).ceil() + f64::from(margin)).clamp(0.0, count);
        (end > first).then_some((first as u32, end as u32))
    };
    let (Some((c0, c1)), Some((r0, r1))) = (
        range(x0 / sx, x1 / sx, tw, l.tiles_across()),
        range(y0 / sy, y1 / sy, th, l.tiles_down()),
    ) else {
        return Vec::new();
    };
    let centre = camera.center;
    let mut tiles: Vec<(f64, usize)> = (r0..r1)
        .flat_map(|row| (c0..c1).map(move |col| (col, row)))
        .filter_map(|(col, row)| {
            let id = p.tile_id(level, col, row)?;
            let ((x, y), (w, h)) = l.base_rect(col, row);
            let (dx, dy) = (x + w / 2.0 - centre.0, y + h / 2.0 - centre.1);
            Some((dx * dx + dy * dy, id))
        })
        .collect();
    tiles.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    tiles.into_iter().map(|(_, id)| id).collect()
}

/// Zoom factor of one wheel event: continuous in `delta_y` (a touchpad sends
/// many small deltas), lines and pages converted to pixels, bounded.
pub fn wheel_zoom_factor(delta_y: f64, delta_mode: u32) -> f64 {
    let px = delta_y
        * match delta_mode {
            1 => 16.0,
            2 => 400.0,
            _ => 1.0,
        };
    (-px / 300.0).exp().clamp(0.5, 2.0)
}

fn tidy(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// Scale bar for `mm_per_screen_px`: length in screen pixels and label, in
/// µm below 1 mm, in mm above (round values 1, 2, 5 × 10ⁿ, at most
/// `target_px` long).
pub fn scale_bar(mm_per_screen_px: f64, target_px: f64) -> (f64, String) {
    let max_mm = mm_per_screen_px * target_px;
    if !(max_mm > 0.0 && max_mm.is_finite()) {
        return (0.0, String::new());
    }
    let decade = 10f64.powf(max_mm.log10().floor());
    let mm = [5.0, 2.0, 1.0]
        .into_iter()
        .map(|k| k * decade)
        .find(|&mm| mm <= max_mm * (1.0 + 1e-9))
        .unwrap_or(decade);
    let label = if mm < 1.0 {
        format!("{} µm", tidy(mm * 1000.0))
    } else {
        format!("{} mm", tidy(mm))
    };
    (mm / mm_per_screen_px, label)
}

/// Equivalent optical magnification (40× ≈ 0.25 µm per CSS pixel).
pub fn magnification(mm_per_css_px: f64) -> f64 {
    10.0 / (mm_per_css_px * 1000.0)
}

/// GPU bytes for the tile textures of one slide view: the visible tiles at
/// worst (level shown reduced twice, one tile of margin on each side), a
/// third more for the coarser levels drawn below, plus 25 %; at least
/// 64 MiB.
pub fn slide_texture_budget(view: (f64, f64), tile: (u32, u32)) -> usize {
    let (tw, th) = (f64::from(tile.0.max(1)), f64::from(tile.1.max(1)));
    let tiles = ((2.0 * view.0 / tw).ceil() + 3.0) * ((2.0 * view.1 / th).ceil() + 3.0);
    let bytes = tiles * tw * th * 4.0 * (4.0 / 3.0) * 1.25;
    (bytes as usize).max(64 << 20)
}

/// The top-left `keep_w × keep_h` pixels of a `width × height` RGBA image.
pub fn crop_rgba(rgba: &[u8], width: u32, height: u32, keep_w: u32, keep_h: u32) -> Vec<u8> {
    let (keep_w, keep_h) = (keep_w.min(width) as usize, keep_h.min(height) as usize);
    let stride = width as usize * 4;
    let mut out = Vec::with_capacity(keep_w * keep_h * 4);
    for row in rgba.chunks_exact(stride).take(keep_h) {
        out.extend_from_slice(&row[..keep_w * 4]);
    }
    out
}

/// Copies a `src_w`-wide RGBA image into `dst` (`dst_w × dst_h`) with its
/// top-left corner at `(x, y)`, cut at the edges of `dst`.
pub fn paste_rgba(dst: &mut [u8], dst_w: u32, dst_h: u32, src: &[u8], src_w: u32, x: u32, y: u32) {
    if src_w == 0 || x >= dst_w {
        return;
    }
    let width = src_w.min(dst_w - x) as usize * 4;
    for (row, line) in src.chunks_exact(src_w as usize * 4).enumerate() {
        let dy = y as usize + row;
        if dy >= dst_h as usize {
            break;
        }
        let start = (dy * dst_w as usize + x as usize) * 4;
        dst[start..start + width].copy_from_slice(&line[..width]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::DicomJson;
    use serde_json::{Value, json};

    /// JSON of one slide instance; integers as strings, like a portal sends
    /// them. `positions` are 1-based (column, row) per frame; empty for none.
    pub(crate) fn slide_instance(
        sop: &str,
        total: (u32, u32),
        tile: (u16, u16),
        positions: &[(i32, i32)],
        image_type: &str,
        spacing: (f64, f64),
    ) -> Value {
        let frames = positions.len().max(1);
        let per_frame: Vec<Value> = positions
            .iter()
            .map(|(c, r)| {
                json!({"0048021A": {"vr": "SQ", "Value": [{
                    "0048021E": {"vr": "SL", "Value": [c.to_string()]},
                    "0048021F": {"vr": "SL", "Value": [r.to_string()]}
                }]}})
            })
            .collect();
        let mut v = json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": [sop]},
            "00080016": {"vr": "UI", "Value": [VL_WSI_SOP_CLASS]},
            "00080060": {"vr": "CS", "Value": ["SM"]},
            "00080008": {"vr": "CS", "Value": image_type.split('\\').collect::<Vec<_>>()},
            "00280008": {"vr": "IS", "Value": [frames.to_string()]},
            "00280010": {"vr": "US", "Value": [tile.1]},
            "00280011": {"vr": "US", "Value": [tile.0]},
            "00280002": {"vr": "US", "Value": [3]},
            "00280004": {"vr": "CS", "Value": ["RGB"]},
            "00280100": {"vr": "US", "Value": [8]},
            "00480006": {"vr": "UL", "Value": [total.0.to_string()]},
            "00480007": {"vr": "UL", "Value": [total.1.to_string()]},
            "00480001": {"vr": "FL", "Value": [f64::from(total.0) * spacing.1]},
            "00480002": {"vr": "FL", "Value": [f64::from(total.1) * spacing.0]},
            "52009229": {"vr": "SQ", "Value": [{
                "00289110": {"vr": "SQ", "Value": [{
                    "00280030": {"vr": "DS", "Value": [spacing.0, spacing.1]}
                }]}
            }]}
        });
        if !per_frame.is_empty() {
            v["52009230"] = json!({"vr": "SQ", "Value": per_frame});
        }
        v
    }

    pub(crate) fn meta(v: Value) -> InstanceMeta {
        InstanceMeta::from_json(&DicomJson::from_value(v).unwrap()).unwrap()
    }

    const VOLUME: &str = "DERIVED\\PRIMARY\\VOLUME\\NONE";

    /// Grid positions (1-based) of `cols × rows` tiles of `tile` pixels.
    fn grid(cols: i32, rows: i32, tile: i32) -> Vec<(i32, i32)> {
        (0..rows)
            .flat_map(|r| (0..cols).map(move |c| (c * tile + 1, r * tile + 1)))
            .collect()
    }

    /// Level 1024×768 (tiles 256) split over two instances, level 512×384.
    fn two_levels(spacing0: (f64, f64), spacing1: (f64, f64)) -> Vec<InstanceMeta> {
        let all = grid(4, 3, 256);
        let (a, b) = all.split_at(6);
        vec![
            meta(slide_instance(
                "a",
                (1024, 768),
                (256, 256),
                a,
                VOLUME,
                spacing0,
            )),
            meta(slide_instance(
                "b",
                (1024, 768),
                (256, 256),
                b,
                VOLUME,
                spacing0,
            )),
            meta(slide_instance(
                "c",
                (512, 384),
                (256, 256),
                &grid(2, 2, 256),
                VOLUME,
                spacing1,
            )),
        ]
    }

    #[test]
    fn detects_slides_by_sop_class_or_modality() {
        let ct = meta(json!({
            "0020000D": {"vr": "UI", "Value": ["1"]},
            "0020000E": {"vr": "UI", "Value": ["2"]},
            "00080018": {"vr": "UI", "Value": ["x"]},
            "00080016": {"vr": "UI", "Value": ["1.2.840.10008.5.1.4.1.1.2"]},
            "00080060": {"vr": "CS", "Value": ["CT"]}
        }));
        assert!(!is_slide(std::slice::from_ref(&ct)));
        let slide = meta(slide_instance(
            "a",
            (512, 512),
            (256, 256),
            &grid(2, 2, 256),
            VOLUME,
            (0.00025, 0.00025),
        ));
        assert!(is_slide(&[slide]));
        let mut v = slide_instance("a", (512, 512), (256, 256), &[], VOLUME, (1.0, 1.0));
        v["00080016"] = json!({"vr": "UI", "Value": ["1.2.3"]});
        assert!(is_slide(&[meta(v.clone())]));
        v.as_object_mut().unwrap().remove("00480006");
        assert!(!is_slide(&[meta(v)]));
    }

    #[test]
    fn groups_instances_into_levels_finest_first() {
        let p = Pyramid::from_instances(&two_levels((0.00025, 0.00025), (0.0005, 0.0005))).unwrap();
        assert_eq!(p.levels.len(), 2);
        assert_eq!((p.levels[0].width, p.levels[0].height), (1024, 768));
        assert_eq!(p.levels[1].downsample, 2.0);
        assert_eq!(
            p.levels[0].tile(1, 0),
            Some(TileRef {
                instance: 0,
                frame: 2
            })
        );
        assert_eq!(
            p.levels[0].tile(3, 2),
            Some(TileRef {
                instance: 1,
                frame: 6
            })
        );
        assert_eq!(
            p.levels[1].tile(1, 1),
            Some(TileRef {
                instance: 2,
                frame: 4
            })
        );
        assert_eq!(p.base_size(), (1024, 768));
        assert_eq!(p.coarsest(), 1);
    }

    #[test]
    fn excludes_label_and_overview_images() {
        let s = (0.00025, 0.00025);
        let instances = vec![
            meta(slide_instance(
                "a",
                (512, 512),
                (256, 256),
                &grid(2, 2, 256),
                VOLUME,
                s,
            )),
            meta(slide_instance(
                "l",
                (300, 200),
                (300, 200),
                &[],
                "ORIGINAL\\PRIMARY\\LABEL\\NONE",
                s,
            )),
            meta(slide_instance(
                "o",
                (400, 200),
                (400, 200),
                &[],
                "ORIGINAL\\PRIMARY\\OVERVIEW\\NONE",
                s,
            )),
            meta(slide_instance(
                "t",
                (128, 128),
                (128, 128),
                &[],
                "DERIVED\\PRIMARY\\THUMBNAIL\\RESAMPLED",
                (0.001, 0.001),
            )),
        ];
        let p = Pyramid::from_instances(&instances).unwrap();
        assert_eq!(p.levels.len(), 2);
        assert_eq!(p.levels[1].width, 128);
        assert_eq!(
            p.levels[1].tile(0, 0),
            Some(TileRef {
                instance: 3,
                frame: 1
            })
        );
    }

    #[test]
    fn tile_size_is_per_level() {
        let mut thumb = slide_instance(
            "t",
            (1920, 376),
            (1920, 376),
            &[],
            "DERIVED\\PRIMARY\\THUMBNAIL\\RESAMPLED",
            (0.016, 0.016),
        );
        thumb["00209311"] = json!({"vr": "CS", "Value": ["TILED_FULL"]});
        let mut base = slide_instance("b", (7680, 1504), (256, 256), &[], VOLUME, (0.004, 0.004));
        base["00209311"] = json!({"vr": "CS", "Value": ["TILED_FULL"]});
        base["00280008"] = json!({"vr": "IS", "Value": ["180"]});
        let p = Pyramid::from_instances(&[meta(base), meta(thumb)]).unwrap();
        let t = &p.levels[1];
        assert_eq!((t.tiles_across(), t.tiles_down()), (1, 1));
        assert_eq!(
            t.tile_rect(0, 0),
            TileRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 376
            }
        );
        assert_eq!(p.levels[0].tiles_across(), 30);
    }

    #[test]
    fn first_frame_wins_for_a_position() {
        let mut positions = grid(2, 1, 256);
        positions.extend(grid(2, 1, 256)); // second focal plane
        let p = Pyramid::from_instances(&[meta(slide_instance(
            "a",
            (512, 256),
            (256, 256),
            &positions,
            VOLUME,
            (0.00025, 0.00025),
        ))])
        .unwrap();
        assert_eq!(
            p.levels[0].tile(1, 0),
            Some(TileRef {
                instance: 0,
                frame: 2
            })
        );
    }

    #[test]
    fn tiled_full_positions_are_computed() {
        let tiled = |frames: u32, offset: Option<u32>| {
            let mut v =
                slide_instance("a", (768, 512), (256, 256), &[], VOLUME, (0.00025, 0.00025));
            v["00209311"] = json!({"vr": "CS", "Value": ["TILED_FULL"]});
            v["00280008"] = json!({"vr": "IS", "Value": [frames.to_string()]});
            if let Some(o) = offset {
                v["00209228"] = json!({"vr": "UL", "Value": [o.to_string()]});
            }
            meta(v)
        };
        // 3×2 tiles, then 6 frames of a second focal plane, ignored.
        let p = Pyramid::from_instances(&[tiled(12, None)]).unwrap();
        assert_eq!(
            p.levels[0].tile(1, 1),
            Some(TileRef {
                instance: 0,
                frame: 5
            })
        );
        assert_eq!(
            p.levels[0].tile(2, 1),
            Some(TileRef {
                instance: 0,
                frame: 6
            })
        );
        // Concatenation: the second part starts at frame offset 3 (row 1).
        let p = Pyramid::from_instances(&[tiled(3, None), tiled(3, Some(3))]).unwrap();
        assert_eq!(
            p.levels[0].tile(0, 1),
            Some(TileRef {
                instance: 1,
                frame: 1
            })
        );
        assert_eq!(
            p.levels[0].tile(2, 0),
            Some(TileRef {
                instance: 0,
                frame: 3
            })
        );
    }

    #[test]
    fn missing_positions_are_reported() {
        let mut v = slide_instance("a", (512, 512), (256, 256), &[], VOLUME, (0.00025, 0.00025));
        v["00280008"] = json!({"vr": "IS", "Value": ["4"]});
        assert_eq!(
            Pyramid::from_instances(&[meta(v)]),
            Err(WsiError::MissingPositions(vec![0]))
        );
        assert_eq!(Pyramid::from_instances(&[]), Err(WsiError::NoLevels));
    }

    #[test]
    fn a_level_of_too_many_tiles_is_refused() {
        // 2^20 × 2^12 pixels in 1 × 1 tiles: 2^32 tiles, whose count wraps
        // to 0 in 32 bits — refused before any grid is sized.
        let mut v = slide_instance(
            "a",
            (1 << 20, 1 << 12),
            (1, 1),
            &[],
            VOLUME,
            (0.00025, 0.00025),
        );
        v["00209311"] = json!({"vr": "CS", "Value": ["TILED_FULL"]});
        assert_eq!(
            Pyramid::from_instances(&[meta(v)]),
            Err(WsiError::TooManyTiles {
                across: 1 << 20,
                down: 1 << 12
            })
        );
        assert_eq!(MAX_TILES, 1 << 24);
    }

    #[test]
    fn tile_rect_is_clipped_at_the_matrix_edge() {
        let p = Pyramid::from_instances(&[meta(slide_instance(
            "a",
            (1000, 700),
            (512, 512),
            &grid(2, 2, 512),
            VOLUME,
            (0.00025, 0.00025),
        ))])
        .unwrap();
        assert_eq!(
            p.levels[0].tile_rect(1, 1),
            TileRect {
                x: 512,
                y: 512,
                width: 488,
                height: 188
            }
        );
    }

    #[test]
    fn base_rect_uses_per_axis_factors() {
        let s = (0.00025, 0.00025);
        let p = Pyramid::from_instances(&[
            meta(slide_instance(
                "a",
                (46000, 32893),
                (512, 512),
                &[(1, 1)],
                VOLUME,
                s,
            )),
            meta(slide_instance(
                "b",
                (360, 257),
                (512, 512),
                &[(1, 1)],
                VOLUME,
                (0.03, 0.03),
            )),
        ])
        .unwrap();
        let ((x, y), (w, h)) = p.levels[1].base_rect(0, 0);
        assert!(x.abs() < 1e-9 && y.abs() < 1e-9);
        assert!(
            (w - 46000.0).abs() < 1e-6 && (h - 32893.0).abs() < 1e-6,
            "{w} × {h}"
        );
    }

    #[test]
    fn tile_ids_are_dense_and_round_trip() {
        let p = Pyramid::from_instances(&two_levels((0.00025, 0.00025), (0.0005, 0.0005))).unwrap();
        assert_eq!(p.tile_count(), 12 + 4);
        for (l, level) in p.levels.iter().enumerate() {
            for row in 0..level.tiles_down() {
                for col in 0..level.tiles_across() {
                    let id = p.tile_id(l, col, row).unwrap();
                    assert!(id < p.tile_count());
                    assert_eq!(p.locate(id), Some((l, col, row)));
                    assert_eq!(p.tile_ref(id), level.tile(col, row));
                }
            }
        }
        assert_eq!(p.level_tiles(1), vec![12, 13, 14, 15]);
        assert_eq!(p.locate(16), None);
    }

    #[test]
    fn unstored_tiles_have_no_id() {
        let p = Pyramid::from_instances(&[meta(slide_instance(
            "a",
            (512, 512),
            (256, 256),
            &[(1, 1), (257, 257)],
            VOLUME,
            (0.00025, 0.00025),
        ))])
        .unwrap();
        assert_eq!(p.tile_id(0, 1, 0), None);
        assert_eq!(p.level_tiles(0), vec![0, 3]);
    }

    #[test]
    fn placeholder_spacing_is_rejected() {
        // As in the samples: 15 mm / base size, repeated on every level.
        let s = (15.0 / 768.0, 15.0 / 1024.0);
        let p = Pyramid::from_instances(&two_levels(s, s)).unwrap();
        assert_eq!(p.spacing_mm, None);
        let square = (0.0002, 0.0002);
        assert_eq!(
            Pyramid::from_instances(&two_levels(square, square))
                .unwrap()
                .spacing_mm,
            None
        );
    }

    #[test]
    fn non_square_spacing_is_rejected() {
        let p = Pyramid::from_instances(&two_levels((0.00025, 0.0004), (0.0005, 0.0008))).unwrap();
        assert_eq!(p.spacing_mm, None);
    }

    #[test]
    fn plausible_spacing_is_kept() {
        // ImagedVolumeWidth/Height = matrix × spacing, as on real slides.
        let p = Pyramid::from_instances(&two_levels((0.00025, 0.00025), (0.0005, 0.0005))).unwrap();
        assert_eq!(p.spacing_mm, Some(0.00025));
    }

    #[test]
    fn absent_pixel_colour_is_converted() {
        assert_eq!(absent_pixel_rgb([65535, 32896, 32896]), [255, 255, 255]);
        assert_eq!(absent_pixel_rgb([65535, 0, 0]), [255, 255, 255]);
        assert_eq!(absent_pixel_rgb([0, 32896, 32896]), [0, 0, 0]);
        let [r, g, b] = absent_pixel_rgb([30000, 50000, 32896]); // a* > 0: reddish
        assert!(r > g && r > b, "{r} {g} {b}");
    }

    #[test]
    fn background_comes_from_the_absent_pixel_value() {
        let mut v = slide_instance(
            "a",
            (512, 512),
            (256, 256),
            &grid(2, 2, 256),
            VOLUME,
            (0.00025, 0.00025),
        );
        assert_eq!(
            Pyramid::from_instances(&[meta(v.clone())])
                .unwrap()
                .background,
            [255, 255, 255]
        );
        v["00480015"] = json!({"vr": "US", "Value": [0, 32896, 32896]});
        assert_eq!(
            Pyramid::from_instances(&[meta(v)]).unwrap().background,
            [0, 0, 0]
        );
    }

    /// Square TILED_FULL levels of `sizes` pixels, tiles of `tile`.
    fn tiled_pyramid(sizes: &[u32], tile: u16) -> Pyramid {
        let instances: Vec<InstanceMeta> = sizes
            .iter()
            .enumerate()
            .map(|(i, &size)| {
                let ds = f64::from(sizes[0]) / f64::from(size);
                let spacing = (0.00025 * ds, 0.00025 * ds);
                let mut v = slide_instance(
                    &format!("i{i}"),
                    (size, size),
                    (tile, tile),
                    &[],
                    VOLUME,
                    spacing,
                );
                let n = size.div_ceil(u32::from(tile));
                v["00209311"] = json!({"vr": "CS", "Value": ["TILED_FULL"]});
                v["00280008"] = json!({"vr": "IS", "Value": [(n * n).to_string()]});
                meta(v)
            })
            .collect();
        Pyramid::from_instances(&instances).unwrap()
    }

    fn camera_at(center: (f64, f64), scale: f64) -> Camera2D {
        Camera2D {
            center,
            scale,
            pixel_aspect: 1.0,
            quarter_turns: 0,
            flip_h: false,
            flip_v: false,
        }
    }

    #[test]
    fn slide_limits_allow_fitting_a_large_slide() {
        let l = slide_limits((78000, 30462), (1500.0, 900.0));
        assert!((l.min - 0.5 * 900.0 / 78000.0).abs() < 1e-12, "{l:?}"); // rotated fit is the smaller
        assert_eq!(l.max, MAX_SLIDE_SCALE);
    }

    #[test]
    fn level_for_scale_picks_the_coarsest_sufficient_level() {
        let p = tiled_pyramid(&[4096, 2048, 1024, 512], 256);
        assert_eq!(level_for_scale(&p, 1.0, None), 0);
        assert_eq!(level_for_scale(&p, 0.5, None), 1);
        assert_eq!(level_for_scale(&p, 0.3, None), 1);
        assert_eq!(level_for_scale(&p, 0.01, None), 3);
        assert_eq!(level_for_scale(&p, 8.0, None), 0);
    }

    #[test]
    fn level_for_scale_has_hysteresis() {
        let p = tiled_pyramid(&[4096, 2048, 1024, 512], 256);
        // In ]0.5, 0.625]: level 0 without history, level 1 kept coming from it.
        assert_eq!(level_for_scale(&p, 0.55, None), 0);
        assert_eq!(level_for_scale(&p, 0.55, Some(1)), 1);
        assert_eq!(level_for_scale(&p, 0.7, Some(1)), 0); // 2 × 0.7 = 1.4 > 1.25
        assert_eq!(level_for_scale(&p, 0.55, Some(0)), 0); // zooming out: level 1 only at 0.5
        assert_eq!(level_for_scale(&p, 0.5, Some(0)), 1);
        assert_eq!(level_for_scale(&p, 0.9, Some(3)), 0); // far away: straight to the ideal
    }

    #[test]
    fn level_for_scale_bounds_minification_on_factor_four() {
        let p4 = tiled_pyramid(&[16384, 4096, 1024], 256);
        assert_eq!(level_for_scale(&p4, 0.3, None), 1); // level 1 magnified 1.2 ≤ 2
        assert_eq!(level_for_scale(&p4, 0.6, None), 0); // level 1 would be magnified 2.4
    }

    #[test]
    fn visible_tiles_cover_the_view_centre_first() {
        let p = tiled_pyramid(&[4096, 2048, 1024, 512], 256);
        let view = (512.0, 512.0);
        let tiles = visible_tiles(&p, 0, &camera_at((2048.0, 2048.0), 1.0), view, 0);
        let mut cells: Vec<(u32, u32)> = tiles
            .iter()
            .map(|&id| {
                let (_, c, r) = p.locate(id).unwrap();
                (c, r)
            })
            .collect();
        cells.sort_unstable();
        assert_eq!(cells, vec![(7, 7), (7, 8), (8, 7), (8, 8)]);
        let tiles = visible_tiles(&p, 0, &camera_at((2100.0, 2100.0), 1.0), view, 0);
        assert_eq!(p.locate(tiles[0]), Some((0, 8, 8)));
        assert_eq!(tiles.len(), 9);
        // Coarser level: the same view covers fewer tiles.
        let coarse = visible_tiles(&p, 2, &camera_at((2048.0, 2048.0), 1.0), view, 0);
        assert_eq!(coarse.len(), 4); // 1024 px level, base 2048 ± 256 → level 448..576
        assert!(coarse.iter().all(|&id| p.locate(id).unwrap().0 == 2));
    }

    #[test]
    fn visible_tiles_skip_unstored_tiles() {
        let s = (0.00025, 0.00025);
        let p = Pyramid::from_instances(&[meta(slide_instance(
            "a",
            (1024, 1024),
            (256, 256),
            &[(1, 1), (513, 513)],
            VOLUME,
            s,
        ))])
        .unwrap();
        let tiles = visible_tiles(&p, 0, &camera_at((512.0, 512.0), 1.0), (1024.0, 1024.0), 0);
        assert_eq!(tiles.len(), 2);
    }

    #[test]
    fn visible_tiles_follow_rotation() {
        let p = tiled_pyramid(&[4096, 2048], 256);
        let mut camera = camera_at((2048.0, 2048.0), 1.0);
        camera.rotate_right();
        camera.flip_horizontal();
        let tiles = visible_tiles(&p, 0, &camera, (1024.0, 256.0), 0);
        // A 1024×256 view turned a quarter: 256 base pixels across, 1024 down.
        let cells: Vec<(u32, u32)> = tiles
            .iter()
            .map(|&id| {
                let (_, c, r) = p.locate(id).unwrap();
                (c, r)
            })
            .collect();
        assert_eq!(cells.len(), 2 * 4, "{cells:?}");
        assert!(
            cells
                .iter()
                .all(|&(c, r)| (7..=8).contains(&c) && (6..=9).contains(&r))
        );
    }

    #[test]
    fn visible_tiles_add_the_margin() {
        let p = tiled_pyramid(&[4096], 256);
        let camera = camera_at((2048.0, 2048.0), 1.0);
        assert_eq!(visible_tiles(&p, 0, &camera, (512.0, 512.0), 1).len(), 16);
        // Clipped at the slide's edge.
        let corner = camera_at((0.0, 0.0), 1.0);
        assert_eq!(visible_tiles(&p, 0, &corner, (512.0, 512.0), 1).len(), 4);
        let outside = camera_at((-5000.0, -5000.0), 1.0);
        assert!(visible_tiles(&p, 0, &outside, (512.0, 512.0), 1).is_empty());
        // A margin or a view larger than the slide stays within its grid.
        let far = camera_at((2048.0, 2048.0), 1e-3);
        assert_eq!(visible_tiles(&p, 0, &far, (1e6, 1e6), 1_000_000).len(), 256);
    }

    #[test]
    fn wheel_zoom_factor_is_continuous_and_bounded() {
        assert!(wheel_zoom_factor(-100.0, 0) > 1.0);
        assert!(wheel_zoom_factor(100.0, 0) < 1.0);
        assert!((wheel_zoom_factor(-4.0, 0) - 1.0).abs() < 0.02);
        assert_eq!(wheel_zoom_factor(-10_000.0, 0), 2.0);
        assert_eq!(wheel_zoom_factor(10_000.0, 0), 0.5);
        assert!((wheel_zoom_factor(3.0, 1) - wheel_zoom_factor(48.0, 0)).abs() < 1e-12);
        assert!((wheel_zoom_factor(-50.0, 0) * wheel_zoom_factor(50.0, 0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn slide_scale_bar_uses_micrometres() {
        let (px, label) = scale_bar(0.0005, 100.0);
        assert!(
            (px - 100.0).abs() < 1e-6 && label == "50 µm",
            "{px} {label}"
        );
        assert_eq!(scale_bar(0.02, 100.0).1, "2 mm");
        assert_eq!(scale_bar(0.00025, 150.0).1, "20 µm");
        assert_eq!(scale_bar(0.0, 100.0), (0.0, String::new()));
    }

    #[test]
    fn magnification_of_quarter_micron_is_40x() {
        assert!((magnification(0.00025) - 40.0).abs() < 1e-9);
        assert!((magnification(0.0005) - 20.0).abs() < 1e-9);
    }

    #[test]
    fn texture_budget_covers_a_4k_view() {
        let p = tiled_pyramid(&[16384, 8192], 256);
        let view = (3840.0, 2160.0);
        // Just above the level switch, level 0 is shown reduced (almost) twice.
        let scale = 0.5001;
        assert_eq!(level_for_scale(&p, scale, None), 0);
        let tiles = visible_tiles(&p, 0, &camera_at((8192.0, 8192.0), scale), view, 1);
        let bytes = tiles.len() * 256 * 256 * 4;
        assert!(
            slide_texture_budget(view, (256, 256)) >= bytes * 4 / 3,
            "{} tiles",
            tiles.len()
        );
        assert_eq!(slide_texture_budget((10.0, 10.0), (256, 256)), 64 << 20);
    }

    /// Builds the pyramid of a real series: `OXIDEVIEWER_WSI_METADATA` names a
    /// file holding the JSON of `/series/{uid}/metadata`.
    #[test]
    #[ignore]
    fn pyramid_from_real_metadata() {
        let path = std::env::var("OXIDEVIEWER_WSI_METADATA").expect("OXIDEVIEWER_WSI_METADATA");
        let bytes = std::fs::read(path).unwrap();
        let instances: Vec<InstanceMeta> = DicomJson::parse_array(&bytes)
            .unwrap()
            .iter()
            .map(|d| InstanceMeta::from_json(d).unwrap())
            .collect();
        assert!(is_slide(&instances));
        let p = Pyramid::from_instances(&instances).unwrap();
        for (i, l) in p.levels.iter().enumerate() {
            println!(
                "level {i}: {}×{} tiles {}×{} ×{:.2} stored {}",
                l.width,
                l.height,
                l.tile_width,
                l.tile_height,
                l.downsample,
                p.level_tiles(i).len()
            );
        }
        println!("spacing {:?} background {:?}", p.spacing_mm, p.background);
    }

    #[test]
    fn paste_rgba_places_and_cuts_the_image() {
        let mut dst = vec![0u8; 3 * 2 * 4];
        let src: Vec<u8> = (1..=16).collect(); // 2×2
        paste_rgba(&mut dst, 3, 2, &src, 2, 2, 1);
        assert_eq!(&dst[..20], &[0; 20]);
        assert_eq!(&dst[20..24], &[1, 2, 3, 4]); // (2, 1) ← (0, 0); the rest is cut
        paste_rgba(&mut dst, 3, 2, &src, 2, 5, 0); // outside: nothing
        assert_eq!(&dst[..20], &[0; 20]);
    }

    #[test]
    fn crop_rgba_keeps_the_top_left_part() {
        let rgba: Vec<u8> = (0..24).collect(); // 3×2
        assert_eq!(crop_rgba(&rgba, 3, 2, 2, 1), (0..8).collect::<Vec<u8>>());
        assert_eq!(crop_rgba(&rgba, 3, 2, 3, 2), rgba);
    }
}
