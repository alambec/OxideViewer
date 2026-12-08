//! GLSL ES 3.00 sources of the 3D view. The fragment shader is the mirror of
//! the CPU oracle `oxideviewer_core::vrt::raycast` (`pixel`, `trace`,
//! `shade`, the functional overlay's `OverlayBox`, the surfaces'
//! `surface::{SurfaceBox, SurfaceWalk, light_crossing}`), with
//! `raycast::pixel_hash`, `transfer::{lut_sample, corrected_alpha,
//! drr_weight}`, `image::VoiWindow::apply`, `Volume::sample_index`,
//! `overlay::OverlayParams::{color, alpha_per_mm}` and
//! `surface::MaskVolume::{sample, gradient}`; each block names the oracle
//! step it follows (spec §1, steps 1–6; spec « vrt-tep-ct » §1, steps
//! 1 bis–6 bis; spec « vrt-rt-seg-dose » §1, steps 1 ter–6 ter; spec
//! « vrt-rtplan » §4 and §5, the perspective ray's step 1 quater and the
//! DRR's steps 5 and 6 quater). A change on either side must be made on the
//! other.

/// Full-screen quad, drawn as a triangle strip in clip coordinates.
pub const VOLUME_VERTEX: &str = r#"#version 300 es
in vec2 a_position;
void main() {
    gl_Position = vec4(a_position, 0.0, 1.0);
}
"#;

/// One ray per fragment. Texture coordinates of the volume are those of
/// the oracle's continuous voxel indices: `(index + 0.5) / n` per axis, so
/// that the hardware `LINEAR` + `CLAMP_TO_EDGE` filter of the `R16F`
/// texture is `Volume::sample_index` (trilinear on the voxel centres,
/// clamped at the border). Distances `t` along the ray are in mm, as in the
/// oracle (the texture coordinates are a scaling of the oracle's mm along
/// each volume axis). The overlay (the PET) has its own texture and matrix
/// (`u_overlay_world_to_tex`), sampled only within the footprint of its
/// voxels (texture coordinates in [0, 1]); with `u_overlay_render == 0`
/// every overlay block is skipped and the CT is cast exactly as without one.
/// The surfaces' masks have their own textures and matrices too
/// (`u_mask_world_to_tex`), read only within their footprint; with
/// `u_object_count == 0` and a render other than « Isosurfaces » every
/// « ter » block is skipped: the image without surfaces. The crossings of
/// step 4 ter are first tested four channels of a texture (four levels of
/// the shells) at a time, an exact shortcut of the oracle's test object by
/// object: most samples cross nothing, and no per-object state is kept along
/// the ray (the coverage of the previous sample is read again when needed).
pub const VOLUME_FRAGMENT: &str = r#"#version 300 es
precision highp float;
precision highp int;
precision highp sampler3D;
precision highp sampler2D;

// raycast::MAX_STEPS: bound of the sample loop.
const int MAX_STEPS = 4096;
// Width of the LUT texture: entry i at texel (i % 64, i / 64) (Ruling R9).
const int LUT_WIDTH = 64;
// raycast::OPAQUE: accumulated opacity that stops a composite ray.
const float OPAQUE = 0.98;
// raycast::SHADE_ALPHA: samples less opaque than this are not shaded.
const float SHADE_ALPHA = 1.0 / 255.0;
// raycast::MIN_GRADIENT: gradients weaker than this (HU/mm) leave the colour unlit.
const float MIN_GRADIENT = 1.0;
// raycast::trace: a ray is parallel to a slab when |direction · axis| < 1e-12 (mm per mm).
const float PARALLEL = 1e-12;
// Stand-ins for the oracle's ±infinity of t_in / t_out.
const float HUGE = 3.0e38;
// raycast::EXIT_MARGIN: margin of the overlay's exit beyond its footprint, in
// texture coordinates (above the rounding of a float coordinate).
const float EXIT_MARGIN = 1e-4;
// mask::MAX_SURFACES: objects drawn (four channels of four mask textures).
const int MAX_SURFACES = 16;
// overlay::MAX_ISOSURFACES: shells of an « Isosurfaces » overlay.
const int MAX_ISOSURFACES = 8;
// Crossings between two samples (step 4 ter): every object and every shell.
const int MAX_CROSSINGS = 24;
// surface::SURFACE_SHADING (always on): ambient, diffuse, specular; shininess.
const vec3 SURFACE_SHADING = vec3(0.25, 0.7, 0.25);
const float SURFACE_SHININESS = 24.0;
// surface::MIN_COVERAGE_GRADIENT: weaker gradients (per mm) light a crossing face on.
const float MIN_COVERAGE_GRADIENT = 1e-6;

uniform sampler3D u_volume;   // R16F modality values, LINEAR, CLAMP_TO_EDGE
uniform sampler2D u_lut;      // RGBA32F, Lut::rgba row after row, 64 entries a row
uniform vec2 u_lut_range;     // Lut::{min_hu, max_hu}
uniform int u_lut_size;       // entries of the LUT (at least 1)
uniform vec2 u_size;          // full-resolution image (the canvas), device pixels
uniform vec3 u_target;        // Camera3D::target
uniform vec3 u_right;         // Camera3D::rotation[0]
uniform vec3 u_up;            // Camera3D::rotation[1]
uniform vec3 u_toward;        // Camera3D::rotation[2], towards the observer
uniform float u_scale;        // Camera3D::scale, device pixels per mm
uniform int u_perspective;    // Camera3D::eye: 1 perspective from u_eye (the beam's-eye view), 0 orthographic
uniform vec3 u_eye;           // Camera3D::eye (0 when orthographic)
uniform mat4 u_world_to_tex;  // patient (LPS mm) → texture coordinates (volume::world_to_tex)
uniform mat3 u_voxel_lps;     // column i: volume axis i / (2 × spacing i) (volume::voxel_lps)
uniform vec3 u_box_min;       // VolumeBox::lo, texture coordinates (volume::crop_tex)
uniform vec3 u_box_max;       // VolumeBox::hi, texture coordinates
uniform float u_step_mm;      // RenderParams::step_mm (> 0)
uniform int u_mode;           // RenderParams::mode: 0 Composite, 1 MIP, 2 MinIP, 3 DRR
uniform vec2 u_voi;           // RenderParams::voi: centre, width (of the DRR, mm of water)
uniform int u_voi_function;   // RenderParams::voi.function: 0 LINEAR, 1 LINEAR_EXACT, 2 SIGMOID
uniform vec3 u_shading;       // Shading::{ambient, diffuse, specular}
uniform float u_shininess;    // Shading::shininess
uniform int u_shade;          // Shading::enabled
uniform int u_jitter;         // RenderParams::jitter
uniform int u_pixel_scale;    // 1: one fragment per pixel; 2: per 2 × 2 block (interaction)
uniform float u_drr_shift;    // RenderParams::drr_shift: the DRR weight's shift s, HU (0 in the other modes)
// The functional overlay (spec « vrt-tep-ct » §4), its values divided by the texture's scale.
uniform sampler3D u_overlay;          // R16F values / scale, LINEAR, CLAMP_TO_EDGE (1 × 1 × 1 empty without one)
uniform sampler2D u_overlay_lut;      // RGBA8 256 × 1, OverlayParams::lut, read by texelFetch
uniform int u_overlay_render;         // 0 none (the CT alone), 1 OverlayRender::Mip, 2 OverlayRender::Volume, 3 OverlayRender::Isosurfaces
uniform mat4 u_overlay_world_to_tex;  // patient → texture coordinates of its (reduced) grid (volume::overlay_world_to_tex)
uniform vec2 u_overlay_window;        // OverlayParams::{lower, upper} / scale
uniform float u_overlay_threshold;    // OverlayParams::threshold / scale
uniform float u_overlay_opacity;      // OverlayParams::opacity, clamped to 0–1
uniform float u_overlay_density;      // OverlayParams::density
uniform vec4 u_overlay_levels[8];     // « Isosurfaces »: level / scale, rgb (0–1), from the highest (OverlayParams::shell_levels)
uniform int u_overlay_level_count;    // shells drawn (0–8; 0 for the other renders)
uniform vec4 u_overlay_shell_levels[2]; // the same levels four a vec4, HUGE past u_overlay_level_count (shell_level_quads)
uniform float u_overlay_shell_alpha;  // OverlayParams::shell_alpha, opacity per traversal of a shell
uniform mat3 u_overlay_voxel_lps;     // column i: overlay axis i × scale / (2 × spacing i) (volume::overlay_voxel_lps)
// The surfaces (spec « vrt-rt-seg-dose » §6): coverage masks, four objects a
// texture, one grid each. Four named samplers: GLSL ES 3.00 indexes an array
// of samplers by constant expressions only.
uniform sampler3D u_mask0;            // RGBA8 coverage (u8 / 255), LINEAR, CLAMP_TO_EDGE (1 × 1 × 1 empty without one)
uniform sampler3D u_mask1;
uniform sampler3D u_mask2;
uniform sampler3D u_mask3;
uniform int u_mask_count;             // mask textures read (0–4): those of the shown objects (SurfaceBox::masks)
uniform mat4 u_mask_world_to_tex[4];  // patient → texture coordinates of each grid (volume::mask_world_to_tex)
uniform mat3 u_mask_voxel_lps[4];     // column i: grid axis i / (2 × spacing i) (volume::mask_voxel_lps)
uniform int u_object_count;           // shown objects (0–16; 0: every « ter » block of the surfaces skipped)
uniform vec4 u_object[16];            // rgb (0–1), opacity per traversal
uniform vec2 u_object_iso[16];        // iso-level, mask texture read × 4 + channel
uniform vec4 u_channel_iso_min[4];    // per mask texture read and channel: lowest iso-level of its objects (2 without one)
uniform vec4 u_channel_iso_max[4];    // highest iso-level of its objects (2 without one)
out vec4 color;

// raycast::pixel_hash: 32-bit unsigned arithmetic, wrapping as the oracle's
// wrapping_mul / wrapping_add; 24 bits, exact in a float, below 1.
float pixel_hash(uint x, uint y) {
    uint h = x * 1973u + y * 9277u + 89173u;
    h ^= h << 13;
    h = h * (h * h * 15731u + 789221u) + 1376312589u;
    return float(h >> 8) / 16777216.0;
}

// Volume::sample_index at texture coordinates `p` (the hardware trilinear
// filter on the voxel centres, clamped at the border); no implicit
// derivatives inside the loop.
float value(vec3 p) {
    return textureLod(u_volume, p, 0.0).r;
}

vec4 lut_entry(int i) {
    return texelFetch(u_lut, ivec2(i % LUT_WIDTH, i / LUT_WIDTH), 0);
}

// transfer::lut_sample: linear interpolation between the two neighbouring
// entries, clamped at both ends; a NaN value reads entry 0.
vec4 lut_sample(float hu) {
    int n = u_lut_size;
    float span = u_lut_range.y - u_lut_range.x;
    float x = 0.0;
    if (span > 0.0 && !isnan(hu)) {
        x = clamp((hu - u_lut_range.x) / span, 0.0, 1.0) * float(n - 1);
    }
    int i0 = min(int(floor(x)), n - 1);
    int i1 = min(i0 + 1, n - 1);
    float t = x - float(i0);
    vec4 a = lut_entry(i0);
    vec4 b = lut_entry(i1);
    return a + (b - a) * t;
}

// transfer::corrected_alpha: opacity of a step of u_step_mm from an
// opacity per mm, 1 − (1 − a)^step (the base kept ≥ 0 for GLSL's pow).
float corrected_alpha(float a) {
    return 1.0 - pow(max(1.0 - a, 0.0), u_step_mm);
}

// Step 5 quater (transfer::drr_weight): weight of a sample of `hu` in the
// DRR's radiological path length, max(0, 1 + (HU − s) / 1000) — the relative
// electron density, linear: air 0, water 1, 1000 HU 2; NaN: 0 (ignored).
float drr_weight(float hu) {
    if (isnan(hu)) return 0.0;
    return max(1.0 + (hu - u_drr_shift) / 1000.0, 0.0);
}

// VoiWindow::apply (the window of MIP / MinIP, of the DRR's path length).
float voi(float x) {
    float c = u_voi.x;
    if (u_voi_function == 1) {
        float w = max(u_voi.y, 1e-30);
        if (x <= c - w / 2.0) return 0.0;
        if (x > c + w / 2.0) return 1.0;
        return (x - c) / w + 0.5;
    }
    if (u_voi_function == 2) {
        float w = max(u_voi.y, 1e-30);
        return 1.0 / (1.0 + exp(-4.0 * (x - c) / w));
    }
    float w = max(u_voi.y, 1.0);
    float low = c - 0.5 - (w - 1.0) / 2.0;
    float high = c - 0.5 + (w - 1.0) / 2.0;
    if (x <= low) return 0.0;
    if (x > high) return 1.0;
    return (x - (c - 0.5)) / (w - 1.0) + 0.5;
}

// raycast::shade: Phong shading of colour `c` at `p` under a light from the
// observer (`toward`, the ray's −direction: u_toward when orthographic).
vec3 shade(vec3 p, vec3 c, vec3 toward) {
    // Gradient by centred differences one voxel apart along each volume
    // axis (index ± 1 = texture coordinate ± 1 / n), turned into patient
    // space: Σ axis i × difference i / (2 × spacing i).
    vec3 e = 1.0 / vec3(textureSize(u_volume, 0));
    vec3 difference = vec3(
        value(p + vec3(e.x, 0.0, 0.0)) - value(p - vec3(e.x, 0.0, 0.0)),
        value(p + vec3(0.0, e.y, 0.0)) - value(p - vec3(0.0, e.y, 0.0)),
        value(p + vec3(0.0, 0.0, e.z)) - value(p - vec3(0.0, 0.0, e.z)));
    vec3 gradient = u_voxel_lps * difference;
    float norm = length(gradient);
    // Weak (or NaN) gradients: the colour unlit.
    if (!(norm >= MIN_GRADIENT)) return c;
    // Normal = −gradient, turned towards the observer; light and half
    // vector = toward.
    vec3 normal = -gradient / norm;
    if (dot(normal, toward) < 0.0) normal = -normal;
    float n_l = max(dot(normal, toward), 0.0);
    float diffuse = u_shading.x + u_shading.y * n_l;
    float specular = u_shading.z * (n_l > 0.0 ? pow(n_l, u_shininess) : 0.0);
    // Clamped to 0–1 before compositing (Ruling R8).
    return clamp(c * diffuse + specular, 0.0, 1.0);
}

// Step 3 bis (raycast::OverlayBox::sample): the overlay's value at its
// texture coordinates `q`, only within the footprint of its voxels — every
// coordinate in [0, 1], the oracle's indices in [−0.5, n − 0.5] (false for
// NaN) — trilinear on its voxel centres, clamped to the outer ones; nothing
// outside (never a border value repeated by CLAMP_TO_EDGE).
bool overlay_sample(vec3 q, out float v) {
    if (!(all(greaterThanEqual(q, vec3(0.0))) && all(lessThanEqual(q, vec3(1.0))))) return false;
    v = textureLod(u_overlay, q, 0.0).r;
    return true;
}

// OverlayParams::color (the rule of fusion::blend): entry round(t × 255) of
// the table, t = (v − lower) / (upper − lower) clamped to [0, 1]; none for
// NaN and at or below lower. t ≥ 0: halves round up, as f64::round.
bool overlay_color(float v, out vec4 c) {
    if (isnan(v) || !(v > u_overlay_window.x)) return false;
    float t = clamp((v - u_overlay_window.x) / max(u_overlay_window.y - u_overlay_window.x, 1e-30), 0.0, 1.0);
    c = texelFetch(u_overlay_lut, ivec2(int(floor(t * 255.0 + 0.5)), 0), 0);
    return true;
}

// OverlayParams::alpha_per_mm_of: opacity per mm of a value whose colour has
// table opacity `table`; 0 at or below the threshold (and for NaN); above,
// min(1, density × opacity × table × t), t = (v − threshold) / (upper −
// threshold) clamped to [0, 1] (1 when upper ≤ threshold: a step).
float overlay_alpha_per_mm(float v, float table) {
    if (!(v > u_overlay_threshold)) return 0.0;
    float t = 1.0;
    if (u_overlay_window.y > u_overlay_threshold) {
        t = clamp((v - u_overlay_threshold) / (u_overlay_window.y - u_overlay_threshold), 0.0, 1.0);
    }
    float a = u_overlay_density * u_overlay_opacity * table * t;
    return isnan(a) ? 0.0 : clamp(a, 0.0, 1.0);
}

// Mask texture `i` (< u_mask_count) at texture coordinates `q`, trilinear
// clamped to its texel centres (LINEAR, CLAMP_TO_EDGE).
vec4 mask_texel(int i, vec3 q) {
    if (i == 0) return textureLod(u_mask0, q, 0.0);
    if (i == 1) return textureLod(u_mask1, q, 0.0);
    if (i == 2) return textureLod(u_mask2, q, 0.0);
    return textureLod(u_mask3, q, 0.0);
}

// Texels of mask texture `i` along each axis.
vec3 mask_size(int i) {
    if (i == 0) return vec3(textureSize(u_mask0, 0));
    if (i == 1) return vec3(textureSize(u_mask1, 0));
    if (i == 2) return vec3(textureSize(u_mask2, 0));
    return vec3(textureSize(u_mask3, 0));
}

// Step 3 ter (surface::MaskVolume::sample): the four channels of mask texture
// `i` at its texture coordinates `q` when they lie within the footprint of its
// texels — every coordinate in [0, 1], the oracle's mask indices in
// [−0.5, n − 0.5] (false for NaN) —, trilinear clamped to the outer centres;
// 0 outside it (never the border texel repeated by CLAMP_TO_EDGE).
vec4 mask_coverage(int i, vec3 q) {
    if (!(all(greaterThanEqual(q, vec3(0.0))) && all(lessThanEqual(q, vec3(1.0))))) return vec4(0.0);
    return mask_texel(i, q);
}

// Step 3 ter (SurfaceWalk::step): the four channels of mask texture `i` at the
// ray's `t`, from its lane (texture coordinates `q0` + `dq` × t) and the part
// of the ray within its footprint (`span`, step 1 ter): read only there (and
// for a texture read, i < u_mask_count), 0 elsewhere. The same expression at
// every call: a sample read again (step 4 ter) is the value read before.
vec4 lane_coverage(int i, float t, vec3 q0, vec3 dq, vec2 span) {
    if (i < u_mask_count && t >= span.x && t <= span.y) return mask_coverage(i, q0 + dq * t);
    return vec4(0.0);
}

// The four booleans of `b` as bits 0–3.
uint channel_bits(bvec4 b) {
    return (b.x ? 1u : 0u) | (b.y ? 2u : 0u) | (b.z ? 4u : 0u) | (b.w ? 8u : 0u);
}

// Steps 1 bis and 1 ter (raycast::footprint_span): the t (mm along the ray of
// texture coordinates `q0` + `dq` × t) between which the ray may lie in the
// footprint [0, 1]³, by the slab method widened by EXIT_MARGIN; empty (x > y)
// when the ray never meets it (a coordinate that does not move along the ray
// lies outside, or the slabs do not overlap).
vec2 footprint_span(vec3 q0, vec3 dq) {
    float enter = -HUGE;
    float exit = HUGE;
    for (int i = 0; i < 3; ++i) {
        if (dq[i] == 0.0) {
            if (!(q0[i] >= 0.0 && q0[i] <= 1.0)) return vec2(HUGE, -HUGE);
            continue;
        }
        float a = (-EXIT_MARGIN - q0[i]) / dq[i];
        float b = (1.0 + EXIT_MARGIN - q0[i]) / dq[i];
        enter = max(enter, min(a, b));
        exit = min(exit, max(a, b));
    }
    return vec2(enter, exit);
}

// Step 4 ter, shading (surface::light_crossing): a crossing of colour `c` where
// the field it is the iso-level of has the patient gradient `gradient` (per
// mm): normal = −gradient normalised, turned toward the observer (`toward`,
// the ray's −direction); Phong of SURFACE_SHADING with light and half vector
// toward the observer; a gradient weaker than 1e-6 per mm (or NaN): a normal
// toward the observer. clamp(c × (0.25 + 0.7 n·l) + 0.25 (n·l)^24).
vec3 light_crossing(vec3 c, vec3 gradient, vec3 toward) {
    float norm = length(gradient);
    float n_l = 1.0;
    // The normal facing the observer: |n · toward|.
    if (norm >= MIN_COVERAGE_GRADIENT) n_l = abs(dot(gradient, toward)) / norm;
    float diffuse = SURFACE_SHADING.x + SURFACE_SHADING.y * n_l;
    float specular = SURFACE_SHADING.z * (n_l > 0.0 ? pow(n_l, SURFACE_SHININESS) : 0.0);
    return clamp(c * diffuse + specular, 0.0, 1.0);
}

// Step 4 ter, shading of an object (surface::SurfaceWalk::light): at its
// mask texture coordinates `q`, the gradient of channel `channel` of mask
// texture `i` by centred differences one texel of ITS grid apart along each
// axis (each sample 0 outside the footprint, as in step 3 ter,
// MaskVolume::gradient), Σ axis i × difference i / (2 × spacing i)
// (u_mask_voxel_lps), lit by light_crossing.
vec3 object_light(int i, int channel, vec3 q, vec3 c, vec3 toward) {
    vec3 e = 1.0 / mask_size(i);
    vec3 difference = vec3(0.0);
    for (int axis = 0; axis < 3; ++axis) {
        vec3 offset = vec3(0.0);
        offset[axis] = e[axis];
        vec4 ahead = mask_coverage(i, q + offset);
        vec4 behind = mask_coverage(i, q - offset);
        difference[axis] = ahead[channel] - behind[channel];
    }
    return light_crossing(c, u_mask_voxel_lps[i] * difference, toward);
}

// Step 4 ter, shading of a shell (raycast::OverlayBox::shell_light): at the
// overlay's texture coordinates `q`, its gradient by centred differences one
// texel of its grid apart (trilinear clamped to the outer centres,
// Volume::sample_index: CLAMP_TO_EDGE), in modality values per mm
// (u_overlay_voxel_lps undoes the texture's scale), lit as the surfaces.
vec3 shell_light(vec3 q, vec3 c, vec3 toward) {
    vec3 e = 1.0 / vec3(textureSize(u_overlay, 0));
    vec3 difference = vec3(
        textureLod(u_overlay, q + vec3(e.x, 0.0, 0.0), 0.0).r - textureLod(u_overlay, q - vec3(e.x, 0.0, 0.0), 0.0).r,
        textureLod(u_overlay, q + vec3(0.0, e.y, 0.0), 0.0).r - textureLod(u_overlay, q - vec3(0.0, e.y, 0.0), 0.0).r,
        textureLod(u_overlay, q + vec3(0.0, 0.0, e.z), 0.0).r - textureLod(u_overlay, q - vec3(0.0, 0.0, e.z), 0.0).r);
    return light_crossing(c, u_overlay_voxel_lps * difference, toward);
}

void main() {
    // raycast::BLACK: what a ray that misses the box (or meets nothing) shows.
    color = vec4(0.0, 0.0, 0.0, 1.0);

    // raycast::pixel: the oracle's pixel (x, y), y counted in rows from the
    // TOP of the full-resolution image. At ½ resolution, fragment (fx, fy)
    // (fy from the bottom of the target) is the full-resolution pixel at
    // the bottom left of its 2 × 2 block (volume::shader_pixel).
    ivec2 frag = ivec2(gl_FragCoord.xy);
    int px = frag.x * u_pixel_scale;
    int py = int(u_size.y) - 1 - frag.y * u_pixel_scale;

    // Step 1 (raycast::pixel → Camera3D::ray): the ray of the pixel centre
    // (px + 0.5, py + 0.5), origin in the camera plane through the target.
    float u = (float(px) + 0.5 - u_size.x / 2.0) / u_scale;
    float w = (float(py) + 0.5 - u_size.y / 2.0) / u_scale;
    vec3 origin = u_target + u_right * u - u_up * w;
    vec3 direction = -u_toward;
    // Step 1 quater (Camera3D::ray, spec « vrt-rtplan » §4): a perspective
    // camera's ray starts at its eye and runs through that point of the image
    // plane, its direction normalised; its near bound is 0 (below). An
    // orthographic camera skips the branch: the ray of the image plane.
    if (u_perspective == 1) {
        direction = normalize(origin - u_eye);
        origin = u_eye;
    }
    // Toward the observer along the ray (raycast::trace's `toward`): what the
    // CT (step 4) and the crossings (step 4 ter) are lit from; orthographic,
    // −(−u_toward) = u_toward exactly.
    vec3 toward = -direction;

    // Step 2 (raycast::jitter): j = pixel_hash(x, y), ½ without jitter.
    float j = u_jitter == 1 ? pixel_hash(uint(px), uint(py)) : 0.5;

    // Step 1 (raycast::trace): entry and exit of the cropped box by the
    // slab method; t in mm along the ray (the direction is a unit vector).
    // Orthographic, t_in is usually negative (the origin lies inside the
    // box's span): never clamped to 0 (step 1 quater bounds a perspective
    // ray's only).
    vec3 o = (u_world_to_tex * vec4(origin, 1.0)).xyz;
    vec3 d = mat3(u_world_to_tex) * direction;
    float t_in = -HUGE;
    float t_out = HUGE;
    for (int i = 0; i < 3; ++i) {
        // Texture units per mm along axis i: the parallel test is on
        // direction · axis i, in mm per mm, as in the oracle.
        float per_mm = length(vec3(u_world_to_tex[0][i], u_world_to_tex[1][i], u_world_to_tex[2][i]));
        if (abs(d[i]) < PARALLEL * per_mm) {
            if (o[i] < u_box_min[i] || o[i] > u_box_max[i]) return;
            continue;
        }
        float a = (u_box_min[i] - o[i]) / d[i];
        float b = (u_box_max[i] - o[i]) / d[i];
        t_in = max(t_in, min(a, b));
        t_out = min(t_out, max(a, b));
    }
    // Step 1 quater: no sample before the ray's near bound — a perspective ray
    // starts at its eye (near = 0: nothing behind the source when it lies in
    // the box); an orthographic one at −∞, t_in unchanged. t is then counted
    // from the eye.
    if (u_perspective == 1) t_in = max(t_in, 0.0);
    // No intersection: opaque black.
    if (!(t_in > -HUGE && t_out < HUGE) || t_in >= t_out) return;

    // Step 1 bis (raycast::OverlayBox::lane): the overlay's texture
    // coordinates along the same ray, from its own grid (never the CT's). The
    // ray's interval stays that of the CT's cropped box: t_in, t_out, the step
    // and the jitter do not change (nor does the CT's image), and the crop
    // cuts the overlay too. Also where the ray leaves the overlay's footprint
    // for good (raycast::OverlayBox::exit): the nearest far side of the slab
    // method on [0, 1] widened by EXIT_MARGIN; −HUGE when the ray never meets
    // it (a coordinate that does not move along the ray lies outside, or the
    // slabs do not overlap); HUGE (never stop) without an overlay.
    vec3 oo = vec3(0.0);
    vec3 od = vec3(0.0);
    float overlay_exit = HUGE;
    if (u_overlay_render != 0) {
        oo = (u_overlay_world_to_tex * vec4(origin, 1.0)).xyz;
        od = mat3(u_overlay_world_to_tex) * direction;
        float overlay_enter = -HUGE;
        for (int i = 0; i < 3; ++i) {
            if (od[i] == 0.0) {
                if (!(oo[i] >= 0.0 && oo[i] <= 1.0)) overlay_exit = -HUGE;
                continue;
            }
            float a = (-EXIT_MARGIN - oo[i]) / od[i];
            float b = (1.0 + EXIT_MARGIN - oo[i]) / od[i];
            overlay_enter = max(overlay_enter, min(a, b));
            overlay_exit = min(overlay_exit, max(a, b));
        }
        if (overlay_enter > overlay_exit) overlay_exit = -HUGE;
    }

    // Step 1 ter (SurfaceBox::walk): each mask texture's coordinates along the
    // same ray, from its own grid (never the CT's), and the part of the ray
    // within its footprint (footprint_span): a texture the ray never meets is
    // never read for this ray, and without a shown object on a texture it
    // meets every « ter » block of the surfaces is skipped. The ray's interval,
    // step and jitter stay those of the CT's cropped box: the crop and the box
    // cut the surfaces, open there.
    vec3 mask_origin[4];
    vec3 mask_step[4];
    vec2 mask_span[4];
    bool walk = false;
    for (int i = 0; i < 4; ++i) {
        mask_origin[i] = vec3(0.0);
        mask_step[i] = vec3(0.0);
        mask_span[i] = vec2(HUGE, -HUGE);
        if (u_object_count == 0 || i >= u_mask_count) continue;
        mask_origin[i] = (u_mask_world_to_tex[i] * vec4(origin, 1.0)).xyz;
        mask_step[i] = mat3(u_mask_world_to_tex[i]) * direction;
        mask_span[i] = footprint_span(mask_origin[i], mask_step[i]);
        if (mask_span[i].x <= mask_span[i].y) walk = true;
    }
    // Steps 3 ter and 4 ter (SurfaceWalk): at the previous sample, for each
    // channel of each texture read (bit texture × 4 + channel), whether its
    // coverage was below the lowest iso-level of its objects and below the
    // highest (u_channel_iso_min / max: both always on a channel without an
    // object); whether a sample was taken (the first one has none before it)
    // and its t. The coverage itself is read again when needed (step 4 ter).
    uint below_min_before = 0u;
    uint below_max_before = 0u;
    bool started = false;
    float t_previous = 0.0;
    // Steps 1 bis and 1 ter, « Isosurfaces »: the overlay's shells (none for the
    // other renders or at opacity 0: every shell block skipped), and its value
    // at the previous sample with its t (none at the ray's first sample and
    // outside its footprint: no shell is crossed there, never at the border of
    // its grid).
    bool isosurfaces = u_overlay_render == 3 && u_overlay_level_count > 0;
    bool before_sampled = false;
    float before_value = 0.0;
    float before_t = 0.0;
    // Step 4 ter: the crossings between two samples, their t and what they are
    // (an object o, or the shell MAX_SURFACES + l: also their rank among equal
    // t), -1 once composited.
    float crossing_t[24];
    int crossing_of[24];

    vec3 rgb = vec3(0.0);
    float alpha = 0.0;
    float extreme = 0.0;
    bool hit = false;
    // Step 5 quater: the DRR's radiological path length, in mm of water,
    // summed in float in the order of the samples (the oracle's f32 sum).
    float path = 0.0;
    // « MIP » overlay: its maximum along the ray (the oracle's peak; peak_hit:
    // a sample holds it).
    float peak = 0.0;
    bool peak_hit = false;
    // On a MIP / MinIP CT (and a DRR), the « shells » composited on their own
    // (steps 5 bis and 5 ter): the surfaces crossed and the emission of a
    // « Volume » overlay, in depth order.
    vec3 shells = vec3(0.0);
    float shells_alpha = 0.0;
    // A composite CT that reached 0.98 under a « MIP » overlay (step 4 bis).
    bool ct_opaque = false;
    for (int k = 0; k < MAX_STEPS; ++k) {
        // Step 2: samples at t_in + (k + j) × step, until the exit.
        float t = t_in + (float(k) + j) * u_step_mm;
        if (t > t_out) break;
        // Step 3 bis: the overlay's value at its texture coordinates (step
        // 1 bis) for this t, only within the footprint of its voxels.
        float functional = 0.0;
        bool sampled = u_overlay_render != 0 && overlay_sample(oo + od * t, functional);
        // Steps 4 bis and 5 bis, « MIP »: running maximum of the overlay's
        // samples, whatever the CT (the oracle starts from −infinity: the
        // first sample counts).
        if (u_overlay_render == 1 && sampled && !isnan(functional) && (!peak_hit || functional > peak)) {
            peak = functional;
            peak_hit = true;
        }
        // Step 4 bis, « MIP »: past 0.98, the CT no longer accumulates, the
        // ray goes on for the overlay alone, until it has left the overlay's
        // footprint for good (step 1 bis). Here only (the oracle goes on: its
        // pick is the first sample of the maximum, which a later, larger
        // sample still moves; this shader computes no pick): also once the
        // maximum is at or above the window's upper bound (and above its
        // lower one), where every later maximum reads the table's last entry.
        if (ct_opaque) {
            if (!sampled && t > overlay_exit) break;
            if (peak_hit && peak > u_overlay_window.x && peak >= u_overlay_window.y) break;
            continue;
        }
        // Steps 3 ter and 4 ter (SurfaceWalk::step): the coverage of each shown
        // object at this sample on its texture's grid (0 outside its
        // footprint), the surfaces crossed since the previous sample (none at
        // the ray's first one: open at the box and the crop); then the shells of
        // an « Isosurfaces » overlay crossed by its values of step 3 bis, only
        // between two samples within its footprint (OverlayBox::cross_shells).
        // Pushed texture by texture (objects in their order on each), then the
        // levels from the highest; ranked as the oracle pushes them (objects in
        // their order, then the levels: crossing_of).
        int crossings = 0;
        if (walk) {
            // Step 3 ter: a texture is read only within its footprint
            // (mask_coverage tests each coordinate; the span spares the samples
            // that cannot be in it).
            vec4 m0 = lane_coverage(0, t, mask_origin[0], mask_step[0], mask_span[0]);
            vec4 m1 = lane_coverage(1, t, mask_origin[1], mask_step[1], mask_span[1]);
            vec4 m2 = lane_coverage(2, t, mask_origin[2], mask_step[2], mask_span[2]);
            vec4 m3 = lane_coverage(3, t, mask_origin[3], mask_step[3], mask_span[3]);
            uint below_min = channel_bits(lessThan(m0, u_channel_iso_min[0]))
                | channel_bits(lessThan(m1, u_channel_iso_min[1])) << 4
                | channel_bits(lessThan(m2, u_channel_iso_min[2])) << 8
                | channel_bits(lessThan(m3, u_channel_iso_min[3])) << 12;
            uint below_max = channel_bits(lessThan(m0, u_channel_iso_max[0]))
                | channel_bits(lessThan(m1, u_channel_iso_max[1])) << 4
                | channel_bits(lessThan(m2, u_channel_iso_max[2])) << 8
                | channel_bits(lessThan(m3, u_channel_iso_max[3])) << 12;
            // Step 4 ter, crossings, four channels at a time (exact): an
            // object of iso-level L in [min, max] of its channel crosses it
            // only if min(m(k − 1), m(k)) < L ≤ max(m(k − 1), m(k)), hence
            // only if a coverage is below max and not both below min — the
            // bits of `possible`; with one object on the channel (min = max),
            // exactly when it crosses. Without one, never. Most samples cross
            // nothing and stop here; the others test their objects one by one.
            uint possible = (below_max | below_max_before) & ~(below_min & below_min_before);
            if (started && possible != 0u) {
                for (int i = 0; i < 4; ++i) {
                    if (((possible >> (4 * i)) & 15u) == 0u) continue;
                    // m(k) of the texture, and m(k − 1) read again at t(k − 1).
                    vec4 now4 = i == 0 ? m0 : (i == 1 ? m1 : (i == 2 ? m2 : m3));
                    vec4 before4 = lane_coverage(i, t_previous, mask_origin[i], mask_step[i], mask_span[i]);
                    for (int o = 0; o < MAX_SURFACES; ++o) {
                        if (o >= u_object_count) break;
                        int code = int(u_object_iso[o].y + 0.5);
                        if (code / 4 != i) continue;
                        float now = now4[code % 4];
                        float before = before4[code % 4];
                        // Step 4 ter, crossings: the object crosses its surface
                        // between samples k − 1 and k when
                        // (m(k − 1) < iso) ≠ (m(k) < iso); the first sample of
                        // the ray (k = 0) has none before it: an object cut by
                        // the box or the crop is open there, never closed by a
                        // flat face. Refined linearly:
                        // t* = t(k − 1) + step × (iso − m(k − 1)) / (m(k) − m(k − 1)).
                        float iso = u_object_iso[o].x;
                        if ((before < iso) == (now < iso)) continue;
                        crossing_t[crossings] = t_previous + u_step_mm * (iso - before) / (now - before);
                        crossing_of[crossings] = o;
                        crossings += 1;
                    }
                }
            }
            below_min_before = below_min;
            below_max_before = below_max;
            started = true;
            t_previous = t;
        }
        if (isosurfaces) {
            // Step 4 ter, « Isosurfaces »: level L is crossed when
            // (v(k − 1) < L) ≠ (v(k) < L), both values within the footprint;
            // a NaN value crosses nothing. Refined linearly as the surfaces.
            // Tested four levels at a time first (exact: the same comparisons;
            // HUGE past the levels, above every finite value).
            if (before_sampled && sampled && !isnan(before_value) && !isnan(functional) && (
                any(notEqual(lessThan(vec4(before_value), u_overlay_shell_levels[0]), lessThan(vec4(functional), u_overlay_shell_levels[0])))
                || any(notEqual(lessThan(vec4(before_value), u_overlay_shell_levels[1]), lessThan(vec4(functional), u_overlay_shell_levels[1]))))) {
                for (int l = 0; l < MAX_ISOSURFACES; ++l) {
                    if (l >= u_overlay_level_count) break;
                    float level = u_overlay_levels[l].x;
                    if ((before_value < level) == (functional < level)) continue;
                    crossing_t[crossings] = before_t + u_step_mm * (level - before_value) / (functional - before_value);
                    crossing_of[crossings] = MAX_SURFACES + l;
                    crossings += 1;
                }
            }
            before_sampled = sampled;
            before_value = functional;
            before_t = t;
        }
        if (crossings > 0) {
            // The crossings in depth order, by successive selection of the
            // smallest t* (ties by rank, crossing_of: the order in which the
            // oracle pushes them, objects then levels — its stable sort), each
            // lit at p(t*) from the observer.
            for (int n = 0; n < MAX_CROSSINGS; ++n) {
                if (n >= crossings) break;
                int best = -1;
                float best_t = 0.0;
                for (int m = 0; m < MAX_CROSSINGS; ++m) {
                    if (m >= crossings) break;
                    if (crossing_of[m] < 0) continue;
                    if (best < 0 || crossing_t[m] < best_t
                        || (crossing_t[m] == best_t && crossing_of[m] < crossing_of[best])) {
                        best = m;
                        best_t = crossing_t[m];
                    }
                }
                int which = crossing_of[best];
                crossing_of[best] = -1;
                if (u_mode != 0 && shells_alpha >= OPAQUE) break;
                vec3 c;
                float a;
                if (which < MAX_SURFACES) {
                    // An object: the gradient of its channel on its own grid.
                    int code = int(u_object_iso[which].y + 0.5);
                    int i = code / 4;
                    c = object_light(i, code % 4, mask_origin[i] + mask_step[i] * best_t, u_object[which].rgb, toward);
                    a = u_object[which].a;
                } else {
                    // A shell: the gradient of the overlay's grid.
                    c = shell_light(oo + od * best_t, u_overlay_levels[which - MAX_SURFACES].yzw, toward);
                    a = u_overlay_shell_alpha;
                }
                if (u_mode == 0) {
                    // Step 4 ter, composition: front to back in the CT's
                    // accumulator with the opacity per traversal
                    // (w = (1 − A) α, C += w c, A += w), before CT sample k, and
                    // before the skip of a transparent one: a crossing in
                    // transparent air or water is drawn; stop at 0.98.
                    float weight = (1.0 - alpha) * a;
                    rgb += weight * c;
                    alpha += weight;
                    if (alpha >= OPAQUE) break;
                } else {
                    // Step 5 ter: front to back in the shells' accumulator, up
                    // to 0.98 for it alone (the CT's extreme, or the DRR's
                    // sum, goes on).
                    float weight = (1.0 - shells_alpha) * a;
                    shells += weight * c;
                    shells_alpha += weight;
                }
            }
            if (u_mode == 0 && alpha >= OPAQUE) {
                // Step 4 bis, « MIP »: the loop goes on for the overlay's maximum.
                if (u_overlay_render == 1) {
                    ct_opaque = true;
                    continue;
                }
                break;
            }
        }
        // Step 3: trilinear value on the voxel centres, clamped at the border.
        vec3 p = o + d * t;
        float hu = value(p);
        // Steps 4 bis and 5 bis, « Volume » (raycast::OverlayBox::emission,
        // one table fetch): the overlay's opacity for this step and unlit
        // colour; none (a_tep = 0) where it is transparent: at or below the
        // threshold, outside its voxels.
        bool emitted = false;
        float a_pet = 0.0;
        vec3 c_pet = vec3(0.0);
        if (u_overlay_render == 2 && sampled) {
            vec4 entry;
            if (overlay_color(functional, entry)) {
                float per_mm = overlay_alpha_per_mm(functional, entry.a);
                if (per_mm > 0.0) {
                    a_pet = corrected_alpha(per_mm);
                    emitted = a_pet > 0.0;
                    c_pet = entry.rgb;
                }
            }
        }
        if (u_mode == 0) {
            // Step 4: colour and opacity per mm from the LUT.
            vec4 e = lut_sample(hu);
            float a = e.a;
            vec3 c = e.rgb;
            if (emitted) {
                // Step 4 bis, « Volume » (a_tep > 0): a_ct and the CT's
                // shaded colour as in step 4 (a_ct = 0 where the CT is
                // transparent or NaN); common sample
                // a = 1 − (1 − a_ct)(1 − a_tep),
                // c = (a_ct c_ct + a_tep c_tep) / (a_ct + a_tep).
                float a_ct = a > 0.0 ? corrected_alpha(a) : 0.0;
                if (u_shade == 1 && a_ct > SHADE_ALPHA) c = shade(p, c, toward);
                c = (a_ct * c + a_pet * c_pet) / (a_ct + a_pet);
                a = 1.0 - (1.0 - a_ct) * (1.0 - a_pet);
            } else {
                // Step 4: transparent (or NaN) samples skipped (also where a
                // « Volume » overlay is transparent: the CT sample exactly as
                // without an overlay); opacity for this step; Phong shading
                // of the samples above 1/255.
                if (!(a > 0.0)) continue;
                a = corrected_alpha(a);
                if (u_shade == 1 && a > SHADE_ALPHA) c = shade(p, c, toward);
            }
            // Step 4: front-to-back compositing, stop at 0.98.
            float weight = (1.0 - alpha) * a;
            rgb += weight * c;
            alpha += weight;
            if (alpha >= OPAQUE) {
                // Step 4 bis, « MIP »: the loop goes on for the overlay's maximum.
                if (u_overlay_render == 1) {
                    ct_opaque = true;
                    continue;
                }
                break;
            }
        } else {
            // Step 5: maximum (MIP) / minimum (MinIP) of the sampled values
            // (the oracle starts from ∓infinity: the first sample counts).
            // Step 5 quater, DRR: the maximum as the MIP's (its pick), and the
            // path length R += w(HU) × step (drr_weight: NaN ignored), no
            // early stop.
            bool maximum = u_mode == 1 || u_mode == 3;
            if (!isnan(hu) && (!hit || (maximum ? hu > extreme : hu < extreme))) {
                extreme = hu;
                hit = true;
            }
            if (u_mode == 3) path += drr_weight(hu) * u_step_mm;
            // Step 5 bis, « Volume »: the overlay composited front to back on
            // its own, in the shells' accumulator after the crossings before
            // this sample (step 5 ter), up to 0.98 for it alone (the CT's
            // extreme, or the DRR's sum, goes on).
            if (emitted && shells_alpha < OPAQUE) {
                float weight = (1.0 - shells_alpha) * a_pet;
                shells += weight * c_pet;
                shells_alpha += weight;
            }
        }
    }

    // Step 6: the CT's colour in floats, on opaque black: composited, or
    // MIP / MinIP in grey through the window, black without any sample.
    // Step 6 quater: a DRR's grey is the window (in mm) of its path length
    // when a sample was taken (not NaN), else black.
    vec3 base = vec3(0.0);
    if (u_mode == 0) {
        base = rgb;
    } else if (hit) {
        base = vec3(clamp(voi(u_mode == 3 ? path : extreme), 0.0, 1.0));
    }
    // Step 6 ter: on a composite CT, nothing more (the surfaces and shells are
    // in its colour). On a MIP / MinIP CT or a DRR, rgb = C_shells +
    // (1 − A_shells) × grey (the surfaces and shells crossed and a « Volume »
    // overlay's emission, composited on their own: steps 5 bis and 5 ter;
    // the grey unchanged without them).
    if (u_mode != 0) base = shells + (1.0 - shells_alpha) * base;
    // Step 6 bis: the overlay on that base, in floats.
    if (u_overlay_render == 1) {
        // « MIP »: the maximum blended as fusion::blend — α = opacity × table
        // opacity, rgb = base (1 − α) + table α; unchanged without a sample or
        // at or below the window's lower bound.
        vec4 entry;
        if (peak_hit && overlay_color(peak, entry)) {
            float a = u_overlay_opacity * entry.a;
            base = base * (1.0 - a) + entry.rgb * a;
        }
    }
    // « Volume »: already composited, with a composite CT (step 4 bis) or on
    // its own on a MIP / MinIP CT or a DRR (steps 5 bis and 6 ter);
    // « Isosurfaces »: its shells too, with the surfaces (steps 4 ter to
    // 6 ter).
    // One 8-bit rounding, at the end (by the RGBA8 target).
    color = vec4(clamp(base, 0.0, 1.0), 1.0);
}
"#;
