//! GLSL ES 3.00 sources. The fragment shader mirrors
//! `oxideviewer_core::image::render_rgba` (VOI LUT functions and inversion),
//! and its fusion pass `oxideviewer_core::fusion::{fusion_sample, blend,
//! blend_signed}`.

pub const VERTEX: &str = r#"#version 300 es
in vec2 a_uv;
uniform mat3 u_matrix;
out vec2 v_uv;
void main() {
    vec3 p = u_matrix * vec3(a_uv, 1.0);
    gl_Position = vec4(p.xy, 0.0, 1.0);
    v_uv = a_uv;
}
"#;

pub const FRAGMENT: &str = r#"#version 300 es
precision highp float;
uniform highp sampler2D u_image;
uniform int u_color;     // 1: RGBA texture, 0: modality values in .r
uniform float u_center;
uniform float u_width;
uniform int u_function;  // 0 LINEAR, 1 LINEAR_EXACT, 2 SIGMOID
uniform int u_invert;    // already combined with MONOCHROME1
uniform float u_brightness; // colour images: core::image::ColorAdjust
uniform float u_contrast;
uniform highp usampler2D u_labels; // segment label of each pixel
uniform sampler2D u_lut;           // 256×1 RGBA colour per label (alpha 0: hidden)
uniform int u_has_labels;
uniform sampler2D u_fractions;     // fraction of each pixel in its segment, in .r
uniform int u_has_fractions;
uniform float u_fraction_lower;    // fractions under it are not drawn
uniform float u_fraction_upper;    // fraction at full opacity / top of u_heat_lut
uniform int u_heat;                // 1: fill coloured by u_heat_lut over the window
uniform sampler2D u_heat_lut;      // 256×1 RGBA colour table of a heatmap
uniform float u_opacity;
uniform int u_outline;
uniform sampler2D u_palette;       // n×1 RGBA pseudo-colour palette
uniform int u_has_palette;
uniform int u_labels_only;         // 1: overlay pass, only the labels (blended)
uniform int u_fusion;              // 1: fusion pass of a functional grid (blended)
uniform highp sampler2D u_fusion_values; // resampled grid, values in .r
uniform sampler2D u_fusion_lut;    // 256×1 RGBA colour table
uniform float u_lower;
uniform float u_upper;
uniform float u_band;              // ≥ 0: signed values, hidden where |v| ≤ u_band
uniform vec4 u_clip;               // image rectangle in the quad's (u, v)
uniform int u_fusion_smooth;       // 1: bilinear between grid points, 0: nearest point
in vec2 v_uv;
out vec4 color;

float voi(float x) {
    if (u_function == 1) {
        float w = max(u_width, 1e-6);
        if (x <= u_center - w / 2.0) return 0.0;
        if (x > u_center + w / 2.0) return 1.0;
        return (x - u_center) / w + 0.5;
    }
    if (u_function == 2) {
        float w = max(u_width, 1e-6);
        return 1.0 / (1.0 + exp(-4.0 * (x - u_center) / w));
    }
    float w = max(u_width, 1.0);
    float lo = u_center - 0.5 - (w - 1.0) / 2.0;
    float hi = u_center - 0.5 + (w - 1.0) / 2.0;
    if (x <= lo) return 0.0;
    if (x > hi) return 1.0;
    return (x - (u_center - 0.5)) / (w - 1.0) + 0.5;
}

// Fraction of the pixel at `p` in its segment: 1 for a binary segmentation
// or a pixel painted since (stored 0).
float fraction_at(ivec2 p) {
    if (u_has_fractions == 0) return 1.0;
    float f = texelFetch(u_fractions, p, 0).r;
    return f > 0.0 ? f : 1.0;
}

// Label drawn at `p`: 0 where the fraction is under the window
// (`FractionDisplay::shows`).
uint label_at(ivec2 p, ivec2 size) {
    ivec2 q = clamp(p, ivec2(0), size - 1);
    uint l = texelFetch(u_labels, q, 0).r;
    if (l == 0u || u_has_fractions == 0) return l;
    return fraction_at(q) >= u_fraction_lower ? l : 0u;
}

// Colour and opacity of a label's fill at `p` (`FractionDisplay::fill`):
// the segment's colour at `u_opacity`; for a fractional segmentation, the
// opacity follows the fraction up to the window's top, or the colour comes
// from the heatmap's table over the window.
vec4 fill(ivec2 p, vec3 segment) {
    if (u_has_fractions == 0) return vec4(segment, u_opacity);
    float f = fraction_at(p);
    if (u_heat == 1) {
        float t = clamp((f - u_fraction_lower) / max(u_fraction_upper - u_fraction_lower, 1e-6), 0.0, 1.0);
        vec4 c = texelFetch(u_heat_lut, ivec2(int(floor(t * 255.0 + 0.5)), 0), 0);
        return vec4(c.rgb, u_opacity * c.a);
    }
    return vec4(segment, u_opacity * min(f / max(u_fraction_upper, 1e-6), 1.0));
}

float fusion_value(vec2 uv) {
    ivec2 size = textureSize(u_fusion_values, 0);
    if (u_fusion_smooth == 0) {
        ivec2 n = clamp(ivec2(floor(uv * vec2(size))), ivec2(0), size - 1);
        return texelFetch(u_fusion_values, n, 0).r;
    }
    vec2 t = uv * vec2(size) - 0.5;
    vec2 f = floor(t);
    vec2 a = t - f;
    ivec2 i = ivec2(f);
    ivec2 hi = size - 1;
    float v00 = texelFetch(u_fusion_values, clamp(i, ivec2(0), hi), 0).r;
    float v10 = texelFetch(u_fusion_values, clamp(i + ivec2(1, 0), ivec2(0), hi), 0).r;
    float v01 = texelFetch(u_fusion_values, clamp(i + ivec2(0, 1), ivec2(0), hi), 0).r;
    float v11 = texelFetch(u_fusion_values, clamp(i + ivec2(1, 1), ivec2(0), hi), 0).r;
    return mix(mix(v00, v10, a.x), mix(v01, v11, a.x), a.y);
}

void main() {
    if (u_fusion == 1) {
        if (v_uv.x < u_clip.x || v_uv.y < u_clip.y || v_uv.x > u_clip.z || v_uv.y > u_clip.w) discard;
        float v = fusion_value(v_uv);
        if (u_band >= 0.0) {
            if (!(abs(v) > u_band)) discard;
        } else if (!(v > u_lower)) discard;
        float t = clamp((v - u_lower) / max(u_upper - u_lower, 1e-30), 0.0, 1.0);
        vec4 c = texelFetch(u_fusion_lut, ivec2(int(floor(t * 255.0 + 0.5)), 0), 0);
        color = vec4(c.rgb, u_opacity * c.a);
        return;
    }
    if (u_labels_only == 1) {
        ivec2 size = textureSize(u_labels, 0);
        ivec2 p = clamp(ivec2(v_uv * vec2(size)), ivec2(0), size - 1);
        uint l = label_at(p, size);
        vec4 c = texelFetch(u_lut, ivec2(int(l), 0), 0);
        if (l == 0u || c.a == 0.0) discard;
        bool edge = u_outline == 1 && (
            label_at(p + ivec2(1, 0), size) != l || label_at(p - ivec2(1, 0), size) != l ||
            label_at(p + ivec2(0, 1), size) != l || label_at(p - ivec2(0, 1), size) != l);
        color = edge ? vec4(c.rgb, 1.0) : fill(p, c.rgb);
        return;
    }
    vec4 t = texture(u_image, v_uv);
    if (u_color == 1) {
        // Mirror of core::image::ColorAdjust::apply: brightness and
        // contrast, then the inversion.
        vec3 c = clamp((t.rgb - 0.5) * u_contrast + 0.5 + u_brightness, 0.0, 1.0);
        if (u_invert == 1) c = 1.0 - c;
        color = vec4(c, 1.0);
    } else {
        float v = voi(t.r);
        if (u_invert == 1) v = 1.0 - v;
        if (u_has_palette == 1) {
            int n = textureSize(u_palette, 0).x;
            int i = int(floor(clamp(v, 0.0, 1.0) * float(n - 1) + 0.5));
            color = vec4(texelFetch(u_palette, ivec2(i, 0), 0).rgb, 1.0);
        } else {
            color = vec4(v, v, v, 1.0);
        }
    }
    if (u_has_labels == 1) {
        ivec2 size = textureSize(u_labels, 0);
        ivec2 p = clamp(ivec2(v_uv * vec2(size)), ivec2(0), size - 1);
        uint l = label_at(p, size);
        if (l > 0u) {
            vec4 c = texelFetch(u_lut, ivec2(int(l), 0), 0);
            if (c.a > 0.0) {
                bool edge = u_outline == 1 && (
                    label_at(p + ivec2(1, 0), size) != l || label_at(p - ivec2(1, 0), size) != l ||
                    label_at(p + ivec2(0, 1), size) != l || label_at(p - ivec2(0, 1), size) != l);
                vec4 f = edge ? vec4(c.rgb, 1.0) : fill(p, c.rgb);
                color.rgb = mix(color.rgb, f.rgb, f.a);
            }
        }
    }
}
"#;
