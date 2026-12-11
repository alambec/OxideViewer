//! WebGL2 image renderer: one texture per frame, VOI in the fragment shader;
//! slides are drawn as one quad per tile (`draw_tiles`). The 3D view has its
//! own ray casting renderer (`volume::VolumeRenderer`).

pub mod context;
mod shaders;
pub mod volume;
mod volume_shaders;

use oxideviewer_core::cache::ByteLru;
use oxideviewer_core::camera::Camera2D;
use oxideviewer_core::geometry::ImagePlane;
use oxideviewer_core::image::{ColorAdjust, VoiFunction, VoiWindow};
use oxideviewer_core::mpr::{Slab, SlabMode};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{
    HtmlCanvasElement, WebGl2RenderingContext as Gl, WebGlProgram, WebGlShader, WebGlTexture,
    WebGlUniformLocation, WebGlVertexArrayObject,
};

use oxideviewer_core::fusion::FusedSlice;

use crate::data::DecodedFrame;

/// GPU memory for frame textures per renderer (viewport), `memory::Budgets::viewport_textures`;
/// least recently drawn textures are deleted beyond it.
fn texture_budget_bytes() -> usize {
    crate::memory::budgets().viewport_textures
}

/// Identifies a drawn image across series: a frame of a series, and which image of that
/// frame (`variant`: 0 for the thin native image, else `FrameKey::variant` of the MPR
/// generation and slab it was made with), so that a texture never outlives the image it holds.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FrameKey {
    pub series: String,
    pub slice: usize,
    pub variant: u64,
}

impl FrameKey {
    /// The thin image of frame `slice` of `series`.
    pub fn thin(series: &str, slice: usize) -> FrameKey {
        FrameKey {
            series: series.to_owned(),
            slice,
            variant: 0,
        }
    }

    /// Frame `slice` of `series` as an image of `variant`.
    pub fn with_variant(series: &str, slice: usize, variant: u64) -> FrameKey {
        FrameKey {
            variant,
            ..FrameKey::thin(series, slice)
        }
    }

    /// The variant of an image made at MPR `generation` (0 for a native stack or the
    /// identity orientation) through `slab` (`None`: thin): 0 for a thin image of generation
    /// 0, otherwise a hash (FNV-1a) of both, never 0.
    pub fn variant(generation: u64, slab: Option<Slab>) -> u64 {
        if generation == 0 && slab.is_none() {
            return 0;
        }
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        };
        eat(&generation.to_le_bytes());
        match slab {
            None => eat(&[0]),
            Some(s) => {
                let mode = match s.mode {
                    SlabMode::Mip => 1,
                    SlabMode::MinIp => 2,
                    SlabMode::Mean => 3,
                };
                eat(&[mode]);
                eat(&s.thickness_mm.to_bits().to_le_bytes());
            }
        }
        hash.max(1)
    }
}

/// Identifies the geometry of a drawn image (BF-04): a hash (FNV-1a) of its `ImagePlane`
/// (position, row and column directions, spacings; rounded to 1e-6) and of its size, so that
/// a cache of what is drawn over an image (resampled PET or dose, RT sections, isodose lines)
/// never serves an image of another orientation that has the same index. The slice
/// thickness does not count (a slab's overlays are those of its central plane).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlaneKey(pub u64);

impl PlaneKey {
    pub fn new(plane: &ImagePlane, size: (u32, u32)) -> PlaneKey {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut eat = |bytes: &[u8]| {
            for &b in bytes {
                hash ^= u64::from(b);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        };
        // Rounded to a millionth (+ 0.0 makes −0 and 0 one value).
        let rounded = |v: f64| ((v * 1e6).round() + 0.0).to_bits().to_le_bytes();
        for v in [plane.position, plane.row_cosines, plane.col_cosines] {
            for c in [v.x, v.y, v.z] {
                eat(&rounded(c));
            }
        }
        eat(&rounded(plane.row_spacing));
        eat(&rounded(plane.col_spacing));
        eat(&size.0.to_le_bytes());
        eat(&size.1.to_le_bytes());
        PlaneKey(hash)
    }
}

impl std::fmt::Display for PlaneKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// One tile of a slide to draw: its quad covers `origin`/`size`, in pixels
/// of the slide's base level.
pub struct DrawTile<'a> {
    pub key: FrameKey,
    pub frame: &'a DecodedFrame,
    pub origin: (f64, f64),
    pub size: (f64, f64),
}

/// Segment labels of the drawn slice and how to show them.
pub struct LabelLayer<'a> {
    /// One label per pixel, row-major, same size as the frame.
    pub labels: &'a [u8],
    /// 256 RGBA colours from `segmentation::color_lut`.
    pub lut: &'a [u8],
    pub opacity: f32,
    pub outline: bool,
    /// Fraction of each pixel in its segment (`fraction × 255`, row-major)
    /// for a fractional segmentation: the fill's opacity is scaled by it (a
    /// labelled pixel at 0 is fully in, e.g. painted since). `None`: binary.
    pub fractions: Option<&'a [u8]>,
    /// Window over the fractions (`segmentation::FractionDisplay`): pixels
    /// under the lower bound are not drawn, the upper one is full opacity
    /// (or the top of `heat_lut`).
    pub fraction_window: (f32, f32),
    /// 256 RGBA colours spread over the window (`Colormap::lut_rgba`);
    /// `None`: the segment's colour.
    pub heat_lut: Option<&'a [u8]>,
}

/// Most functional grids drawn over one image (a PET and a dose).
pub const MAX_FUSIONS: usize = 2;

/// A functional grid (PET, dose) drawn over the image, under the label layers.
pub struct FusionLayer<'a> {
    /// Identifies the grid's values (re-uploaded when it changes).
    pub key: String,
    pub slice: &'a FusedSlice,
    /// Size of the image, to clip the grid to it.
    pub image: (u32, u32),
    /// 256 RGBA colours (`Colormap::lut_rgba`).
    pub lut: &'a [u8],
    /// Window, in the grid's values.
    pub lower: f32,
    pub upper: f32,
    pub opacity: f32,
    /// Signed values (a dose error, `fusion::blend_signed`): transparent
    /// where `|v| ≤ band`, the window's end colours beyond it; `None`:
    /// transparent at or below `lower` (`fusion::blend`).
    pub band: Option<f32>,
}

struct Uniforms {
    matrix: Option<WebGlUniformLocation>,
    color: Option<WebGlUniformLocation>,
    center: Option<WebGlUniformLocation>,
    width: Option<WebGlUniformLocation>,
    function: Option<WebGlUniformLocation>,
    invert: Option<WebGlUniformLocation>,
    brightness: Option<WebGlUniformLocation>,
    contrast: Option<WebGlUniformLocation>,
    image: Option<WebGlUniformLocation>,
    labels: Option<WebGlUniformLocation>,
    lut: Option<WebGlUniformLocation>,
    has_labels: Option<WebGlUniformLocation>,
    fractions: Option<WebGlUniformLocation>,
    has_fractions: Option<WebGlUniformLocation>,
    fraction_lower: Option<WebGlUniformLocation>,
    fraction_upper: Option<WebGlUniformLocation>,
    heat: Option<WebGlUniformLocation>,
    heat_lut: Option<WebGlUniformLocation>,
    opacity: Option<WebGlUniformLocation>,
    outline: Option<WebGlUniformLocation>,
    labels_only: Option<WebGlUniformLocation>,
    palette: Option<WebGlUniformLocation>,
    has_palette: Option<WebGlUniformLocation>,
    fusion: Option<WebGlUniformLocation>,
    fusion_values: Option<WebGlUniformLocation>,
    fusion_lut: Option<WebGlUniformLocation>,
    lower: Option<WebGlUniformLocation>,
    upper: Option<WebGlUniformLocation>,
    band: Option<WebGlUniformLocation>,
    clip: Option<WebGlUniformLocation>,
    fusion_smooth: Option<WebGlUniformLocation>,
}

pub struct GlRenderer {
    gl: Gl,
    canvas: HtmlCanvasElement,
    program: WebGlProgram,
    vao: WebGlVertexArrayObject,
    uniforms: Uniforms,
    /// Float textures can be sampled with LINEAR filtering.
    float_linear: bool,
    /// Images and fusion grids interpolated between pixels; `false`: each pixel a square
    /// (« Pixels nets », nearest neighbour).
    smooth: bool,
    textures: ByteLru<FrameKey, WebGlTexture>,
    /// Labels of the drawn slice, re-uploaded on every draw.
    label_texture: WebGlTexture,
    lut_texture: WebGlTexture,
    /// Fractions of the drawn layer, when it has any.
    fraction_texture: WebGlTexture,
    heat_lut_texture: WebGlTexture,
    palette_texture: WebGlTexture,
    /// Functional grid of the last fusion drawn, and its key.
    /// Values of the functional grids (one per fusion layer drawn).
    fusion_textures: [WebGlTexture; MAX_FUSIONS],
    fusion_keys: [Option<String>; MAX_FUSIONS],
    fusion_lut_texture: WebGlTexture,
}

/// The `webgl2` context of `canvas`, with a drawing buffer kept after
/// compositing (`preserveDrawingBuffer`, for the PNG capture) and no
/// antialiasing.
/// Why a renderer could not be made: the browser gave a context already lost (too many
/// contexts, no GPU memory left, as after a long session on an iPad). The cell waits for its
/// restoration (`render::context`) instead of failing.
pub const CONTEXT_LOST: &str = "contexte graphique perdu";

fn webgl2_context(canvas: &HtmlCanvasElement) -> Result<Gl, String> {
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"preserveDrawingBuffer".into(), &JsValue::TRUE)
        .map_err(|_| "context options")?;
    js_sys::Reflect::set(&options, &"antialias".into(), &JsValue::FALSE)
        .map_err(|_| "context options")?;
    canvas
        .get_context_with_context_options("webgl2", &options)
        .map_err(|_| "WebGL2 indisponible")?
        .ok_or("WebGL2 indisponible")?
        .dyn_into::<Gl>()
        .map_err(|_| "WebGL2 indisponible".to_owned())
        .and_then(|gl| {
            if gl.is_context_lost() {
                Err(CONTEXT_LOST.to_owned())
            } else {
                Ok(gl)
            }
        })
}

/// A compiler's or linker's log, or why there is none: a context lost meanwhile.
fn failure_log(gl: &Gl, log: Option<String>) -> String {
    match log.filter(|l| !l.trim().is_empty()) {
        Some(log) => log,
        None if gl.is_context_lost() => CONTEXT_LOST.to_owned(),
        None => "échec du pilote graphique, sans message".to_owned(),
    }
}

/// Compiles and links a program (the compiler's or linker's log as the
/// error); the shaders are flagged for deletion with it.
fn link_program(gl: &Gl, vertex: &str, fragment: &str) -> Result<WebGlProgram, String> {
    let vertex = compile(gl, Gl::VERTEX_SHADER, vertex)?;
    let fragment = compile(gl, Gl::FRAGMENT_SHADER, fragment).inspect_err(|_| {
        gl.delete_shader(Some(&vertex));
    })?;
    let program = gl.create_program().ok_or_else(|| failure_log(gl, None))?;
    gl.attach_shader(&program, &vertex);
    gl.attach_shader(&program, &fragment);
    gl.link_program(&program);
    gl.delete_shader(Some(&vertex));
    gl.delete_shader(Some(&fragment));
    if gl
        .get_program_parameter(&program, Gl::LINK_STATUS)
        .as_bool()
        != Some(true)
    {
        let log = failure_log(gl, gl.get_program_info_log(&program));
        gl.delete_program(Some(&program));
        return Err(log);
    }
    Ok(program)
}

/// Loses the context of `canvas` (browsers cap live contexts) once the
/// canvas has left the document: Leptos may hand the canvas to the next
/// viewport when it rebuilds the view in place, which keeps its context.
fn release_context(gl: &Gl, canvas: &HtmlCanvasElement) {
    let (gl, canvas) = (gl.clone(), canvas.clone());
    leptos::prelude::set_timeout(
        move || {
            if canvas.is_connected() {
                return;
            }
            if let Ok(Some(extension)) = gl.get_extension("WEBGL_lose_context") {
                let lose = js_sys::Reflect::get(&extension, &"loseContext".into())
                    .ok()
                    .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
                if let Some(lose) = lose {
                    let _ = lose.call0(&extension);
                }
            }
        },
        std::time::Duration::ZERO,
    );
}

fn compile(gl: &Gl, kind: u32, source: &str) -> Result<WebGlShader, String> {
    let shader = gl.create_shader(kind).ok_or("create_shader")?;
    gl.shader_source(&shader, source);
    gl.compile_shader(&shader);
    if gl
        .get_shader_parameter(&shader, Gl::COMPILE_STATUS)
        .as_bool()
        == Some(true)
    {
        Ok(shader)
    } else {
        let log = failure_log(gl, gl.get_shader_info_log(&shader));
        gl.delete_shader(Some(&shader));
        Err(log)
    }
}

impl GlRenderer {
    pub fn new(canvas: &HtmlCanvasElement) -> Result<GlRenderer, String> {
        let gl = webgl2_context(canvas)?;
        let program = link_program(&gl, shaders::VERTEX, shaders::FRAGMENT)?;

        // Unit quad in texture coordinates, drawn as a triangle strip.
        let vao = gl.create_vertex_array().ok_or("create_vertex_array")?;
        gl.bind_vertex_array(Some(&vao));
        let buffer = gl.create_buffer().ok_or("create_buffer")?;
        gl.bind_buffer(Gl::ARRAY_BUFFER, Some(&buffer));
        let quad = js_sys::Float32Array::from(&[0.0f32, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0][..]);
        gl.buffer_data_with_array_buffer_view(Gl::ARRAY_BUFFER, &quad, Gl::STATIC_DRAW);
        let location = gl.get_attrib_location(&program, "a_uv") as u32;
        gl.enable_vertex_attrib_array(location);
        gl.vertex_attrib_pointer_with_i32(location, 2, Gl::FLOAT, false, 0, 0);
        gl.bind_vertex_array(None);

        let uniform = |name| gl.get_uniform_location(&program, name);
        let uniforms = Uniforms {
            matrix: uniform("u_matrix"),
            color: uniform("u_color"),
            center: uniform("u_center"),
            width: uniform("u_width"),
            function: uniform("u_function"),
            invert: uniform("u_invert"),
            brightness: uniform("u_brightness"),
            contrast: uniform("u_contrast"),
            image: uniform("u_image"),
            labels: uniform("u_labels"),
            lut: uniform("u_lut"),
            has_labels: uniform("u_has_labels"),
            fractions: uniform("u_fractions"),
            has_fractions: uniform("u_has_fractions"),
            fraction_lower: uniform("u_fraction_lower"),
            fraction_upper: uniform("u_fraction_upper"),
            heat: uniform("u_heat"),
            heat_lut: uniform("u_heat_lut"),
            opacity: uniform("u_opacity"),
            outline: uniform("u_outline"),
            labels_only: uniform("u_labels_only"),
            palette: uniform("u_palette"),
            has_palette: uniform("u_has_palette"),
            fusion: uniform("u_fusion"),
            fusion_values: uniform("u_fusion_values"),
            fusion_lut: uniform("u_fusion_lut"),
            lower: uniform("u_lower"),
            upper: uniform("u_upper"),
            band: uniform("u_band"),
            fusion_smooth: uniform("u_fusion_smooth"),
            clip: uniform("u_clip"),
        };
        let label_texture = gl.create_texture().ok_or("create_texture")?;
        let lut_texture = gl.create_texture().ok_or("create_texture")?;
        let fraction_texture = gl.create_texture().ok_or("create_texture")?;
        let heat_lut_texture = gl.create_texture().ok_or("create_texture")?;
        let palette_texture = gl.create_texture().ok_or("create_texture")?;
        let fusion_textures = [
            gl.create_texture().ok_or("create_texture")?,
            gl.create_texture().ok_or("create_texture")?,
        ];
        let fusion_lut_texture = gl.create_texture().ok_or("create_texture")?;
        let float_linear = gl
            .get_extension("OES_texture_float_linear")
            .ok()
            .flatten()
            .is_some();
        gl.pixel_storei(Gl::UNPACK_ALIGNMENT, 1);
        Ok(GlRenderer {
            gl,
            canvas: canvas.clone(),
            program,
            vao,
            uniforms,
            float_linear,
            smooth: true,
            textures: ByteLru::new(texture_budget_bytes()),
            label_texture,
            lut_texture,
            fraction_texture,
            heat_lut_texture,
            palette_texture,
            fusion_textures,
            fusion_keys: [None, None],
            fusion_lut_texture,
        })
    }

    /// Changes the GPU memory kept for textures (slides need more than a
    /// stack, depending on the view size), deleting those beyond it.
    pub fn set_texture_budget(&mut self, bytes: usize) {
        for (_, evicted) in self.textures.set_budget(bytes) {
            self.gl.delete_texture(Some(&evicted));
        }
    }

    /// Interpolates images and fusion grids between pixels (`true`, the default) or draws
    /// each pixel as a square (nearest neighbour), from the next draw.
    pub fn set_smooth(&mut self, smooth: bool) {
        self.smooth = smooth;
    }

    /// The filter of an image texture: linear when smoothing and the texture allows it.
    fn image_filter(&self, frame: &DecodedFrame) -> u32 {
        if self.smooth && (frame.rgba.is_some() || self.float_linear) {
            Gl::LINEAR
        } else {
            Gl::NEAREST
        }
    }

    /// Sets the filter of `texture` (bound to the active unit) for the smoothing in force.
    fn apply_filter(&self, texture: &WebGlTexture, frame: &DecodedFrame) {
        let gl = &self.gl;
        let filter = self.image_filter(frame) as i32;
        gl.bind_texture(Gl::TEXTURE_2D, Some(texture));
        gl.tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MIN_FILTER, filter);
        gl.tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_MAG_FILTER, filter);
    }

    /// Sets the drawing buffer size, in device pixels.
    pub fn resize(&self, width: u32, height: u32) {
        self.gl.viewport(0, 0, width as i32, height as i32);
    }

    pub fn clear(&self) {
        self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
        self.gl.clear(Gl::COLOR_BUFFER_BIT);
    }

    fn texture(&mut self, key: &FrameKey, frame: &DecodedFrame) -> Result<WebGlTexture, String> {
        if let Some(texture) = self.textures.get(key).cloned() {
            self.apply_filter(&texture, frame);
            return Ok(texture);
        }
        let gl = &self.gl;
        let texture = gl.create_texture().ok_or("create_texture")?;
        gl.bind_texture(Gl::TEXTURE_2D, Some(&texture));
        let (w, h) = (frame.width as i32, frame.height as i32);
        match &frame.rgba {
            Some(rgba) => {
                gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
                    Gl::TEXTURE_2D,
                    0,
                    Gl::RGBA8 as i32,
                    w,
                    h,
                    0,
                    Gl::RGBA,
                    Gl::UNSIGNED_BYTE,
                    Some(rgba),
                )
                .map_err(|e| format!("{e:?}"))?;
            }
            None => {
                let values = js_sys::Float32Array::from(&frame.values[..]);
                gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_array_buffer_view(
                    Gl::TEXTURE_2D, 0, Gl::R32F as i32, w, h, 0, Gl::RED, Gl::FLOAT, Some(&values),
                )
                .map_err(|e| format!("{e:?}"))?;
            }
        }
        self.apply_filter(&texture, frame);
        gl.tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE as i32);
        gl.tex_parameteri(Gl::TEXTURE_2D, Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE as i32);
        let bytes = frame.width as usize * frame.height as usize * 4;
        for (_, evicted) in self.textures.insert(key.clone(), texture.clone(), bytes) {
            gl.delete_texture(Some(&evicted));
        }
        Ok(texture)
    }

    fn upload_labels(&self, frame: &DecodedFrame, layer: &LabelLayer) -> Result<(), String> {
        let gl = &self.gl;
        let upload =
            |texture: &WebGlTexture, internal: u32, w: i32, h: i32, format: u32, data: &[u8]| {
                gl.bind_texture(Gl::TEXTURE_2D, Some(texture));
                gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
                    Gl::TEXTURE_2D,
                    0,
                    internal as i32,
                    w,
                    h,
                    0,
                    format,
                    Gl::UNSIGNED_BYTE,
                    Some(data),
                )
                .map_err(|e| format!("{e:?}"))?;
                for (parameter, value) in [
                    (Gl::TEXTURE_MIN_FILTER, Gl::NEAREST),
                    (Gl::TEXTURE_MAG_FILTER, Gl::NEAREST),
                    (Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE),
                    (Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameteri(Gl::TEXTURE_2D, parameter, value as i32);
                }
                Ok::<(), String>(())
            };
        let (w, h) = (frame.width as i32, frame.height as i32);
        upload(
            &self.label_texture,
            Gl::R8UI,
            w,
            h,
            Gl::RED_INTEGER,
            layer.labels,
        )?;
        upload(&self.lut_texture, Gl::RGBA8, 256, 1, Gl::RGBA, layer.lut)?;
        if let Some(fractions) = layer.fractions {
            upload(&self.fraction_texture, Gl::R8, w, h, Gl::RED, fractions)?;
            if let Some(lut) = layer.heat_lut.filter(|l| l.len() == 256 * 4) {
                upload(&self.heat_lut_texture, Gl::RGBA8, 256, 1, Gl::RGBA, lut)?;
            }
        }
        gl.bind_texture(Gl::TEXTURE_2D, None);
        Ok(())
    }

    /// Clears the view and draws `frame` through `camera` with the given VOI
    /// (grey frames) or brightness and contrast (`color`, colour frames),
    /// then the functional grids of `fusions` (at most `MAX_FUSIONS`), then
    /// the label layers, bottom to top.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        key: &FrameKey,
        frame: &DecodedFrame,
        camera: &Camera2D,
        view: (f64, f64),
        voi: &VoiWindow,
        color: &ColorAdjust,
        invert: bool,
        layers: &[LabelLayer],
        palette: Option<&[u8]>,
        fusions: &[FusionLayer],
    ) -> Result<(), String> {
        let fusions = &fusions[..fusions.len().min(MAX_FUSIONS)];
        let texture = self.texture(key, frame)?;
        // A palette colours grey images only.
        let palette = palette.filter(|p| p.len() >= 4 && !frame.is_color());
        if let Some(palette) = palette {
            self.upload_palette(palette)?;
        }
        for (i, f) in fusions.iter().enumerate() {
            self.upload_fusion_values(i, f)?;
        }
        // Under a fusion, every label layer is drawn over it.
        let (first, overlays) = match layers.split_first() {
            Some((first, rest)) if fusions.is_empty() => (Some(first), rest),
            _ => (None, layers),
        };
        if let Some(layer) = first {
            self.upload_labels(frame, layer)?;
        }
        let gl = &self.gl;
        self.clear();
        gl.use_program(Some(&self.program));
        gl.bind_vertex_array(Some(&self.vao));
        gl.active_texture(Gl::TEXTURE0);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&texture));
        let u = &self.uniforms;
        let matrix = camera.clip_matrix((frame.width, frame.height), view);
        gl.uniform_matrix3fv_with_f32_array(u.matrix.as_ref(), false, &matrix);
        gl.uniform1i(u.color.as_ref(), i32::from(frame.is_color()));
        gl.uniform1f(u.center.as_ref(), voi.center as f32);
        gl.uniform1f(u.width.as_ref(), voi.width as f32);
        let function = match voi.function {
            VoiFunction::Linear => 0,
            VoiFunction::LinearExact => 1,
            VoiFunction::Sigmoid => 2,
        };
        gl.uniform1i(u.function.as_ref(), function);
        gl.uniform1i(u.invert.as_ref(), i32::from(invert));
        gl.uniform1f(u.brightness.as_ref(), color.brightness);
        gl.uniform1f(u.contrast.as_ref(), color.contrast);
        gl.uniform1i(u.image.as_ref(), 0);
        gl.uniform1i(u.labels.as_ref(), 1);
        gl.uniform1i(u.lut.as_ref(), 2);
        gl.uniform1i(u.fractions.as_ref(), 6);
        gl.uniform1i(u.heat_lut.as_ref(), 7);
        gl.uniform1i(u.labels_only.as_ref(), 0);
        gl.uniform1i(u.has_labels.as_ref(), i32::from(first.is_some()));
        gl.uniform1i(u.palette.as_ref(), 3);
        gl.uniform1i(u.has_palette.as_ref(), i32::from(palette.is_some()));
        gl.uniform1i(u.fusion.as_ref(), 0);
        gl.uniform1i(u.fusion_values.as_ref(), 4);
        gl.uniform1i(u.fusion_lut.as_ref(), 5);
        self.bind_labels(first);
        gl.draw_arrays(Gl::TRIANGLE_STRIP, 0, 4);
        for (i, f) in fusions.iter().enumerate() {
            self.upload_fusion_lut(f)?;
            let (gl, u) = (&self.gl, &self.uniforms);
            gl.use_program(Some(&self.program));
            let (origin, size) = (f.slice.origin, f.slice.size);
            let fusion_matrix = camera.tile_clip_matrix(origin, size, view);
            gl.uniform_matrix3fv_with_f32_array(u.matrix.as_ref(), false, &fusion_matrix);
            let (w, h) = (f64::from(f.image.0), f64::from(f.image.1));
            gl.uniform4f(
                u.clip.as_ref(),
                (-origin.0 / size.0) as f32,
                (-origin.1 / size.1) as f32,
                ((w - origin.0) / size.0) as f32,
                ((h - origin.1) / size.1) as f32,
            );
            gl.uniform1f(u.lower.as_ref(), f.lower);
            gl.uniform1f(u.upper.as_ref(), f.upper);
            gl.uniform1f(u.band.as_ref(), f.band.map_or(-1.0, |b| b.max(0.0)));
            gl.uniform1i(u.fusion_smooth.as_ref(), i32::from(self.smooth));
            gl.uniform1f(u.opacity.as_ref(), f.opacity);
            gl.uniform1i(u.fusion.as_ref(), 1);
            gl.active_texture(Gl::TEXTURE4);
            gl.bind_texture(Gl::TEXTURE_2D, Some(&self.fusion_textures[i]));
            gl.active_texture(Gl::TEXTURE5);
            gl.bind_texture(Gl::TEXTURE_2D, Some(&self.fusion_lut_texture));
            gl.active_texture(Gl::TEXTURE0);
            gl.enable(Gl::BLEND);
            gl.blend_func_separate(Gl::SRC_ALPHA, Gl::ONE_MINUS_SRC_ALPHA, Gl::ZERO, Gl::ONE);
            gl.draw_arrays(Gl::TRIANGLE_STRIP, 0, 4);
            gl.disable(Gl::BLEND);
            gl.uniform1i(u.fusion.as_ref(), 0);
            gl.uniform_matrix3fv_with_f32_array(u.matrix.as_ref(), false, &matrix);
        }
        let (gl, u) = (&self.gl, &self.uniforms);
        // Further layers are blended over the result, keeping it opaque.
        if !overlays.is_empty() {
            gl.enable(Gl::BLEND);
            gl.blend_func_separate(Gl::SRC_ALPHA, Gl::ONE_MINUS_SRC_ALPHA, Gl::ZERO, Gl::ONE);
            gl.uniform1i(u.labels_only.as_ref(), 1);
            for layer in overlays {
                self.upload_labels(frame, layer)?;
                self.bind_labels(Some(layer));
                gl.draw_arrays(Gl::TRIANGLE_STRIP, 0, 4);
            }
            gl.disable(Gl::BLEND);
        }
        gl.bind_vertex_array(None);
        Ok(())
    }

    /// Clears the view to `background` and draws the tiles of a slide, in
    /// order (coarse levels first, so finer tiles cover them). Grey tiles go
    /// through `voi`, colour tiles are drawn as they are.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_tiles(
        &mut self,
        tiles: &[DrawTile],
        camera: &Camera2D,
        view: (f64, f64),
        voi: &VoiWindow,
        invert: bool,
        background: [u8; 3],
    ) -> Result<(), String> {
        let gl = self.gl.clone();
        let [r, g, b] = background.map(|c| f32::from(c) / 255.0);
        gl.clear_color(r, g, b, 1.0);
        gl.clear(Gl::COLOR_BUFFER_BIT);
        gl.use_program(Some(&self.program));
        gl.bind_vertex_array(Some(&self.vao));
        gl.active_texture(Gl::TEXTURE0);
        {
            let u = &self.uniforms;
            gl.uniform1f(u.center.as_ref(), voi.center as f32);
            gl.uniform1f(u.width.as_ref(), voi.width as f32);
            let function = match voi.function {
                VoiFunction::Linear => 0,
                VoiFunction::LinearExact => 1,
                VoiFunction::Sigmoid => 2,
            };
            gl.uniform1i(u.function.as_ref(), function);
            gl.uniform1i(u.invert.as_ref(), i32::from(invert));
            // Slides keep their colours: no brightness or contrast.
            gl.uniform1f(u.brightness.as_ref(), ColorAdjust::IDENTITY.brightness);
            gl.uniform1f(u.contrast.as_ref(), ColorAdjust::IDENTITY.contrast);
            gl.uniform1i(u.image.as_ref(), 0);
            gl.uniform1i(u.labels.as_ref(), 1);
            gl.uniform1i(u.lut.as_ref(), 2);
            gl.uniform1i(u.labels_only.as_ref(), 0);
            gl.uniform1i(u.has_labels.as_ref(), 0);
            gl.uniform1i(u.has_palette.as_ref(), 0);
            gl.uniform1i(u.fusion.as_ref(), 0);
        }
        for tile in tiles {
            let texture = self.texture(&tile.key, tile.frame)?;
            gl.bind_texture(Gl::TEXTURE_2D, Some(&texture));
            let u = &self.uniforms;
            let matrix = camera.tile_clip_matrix(tile.origin, tile.size, view);
            gl.uniform_matrix3fv_with_f32_array(u.matrix.as_ref(), false, &matrix);
            gl.uniform1i(u.color.as_ref(), i32::from(tile.frame.is_color()));
            gl.draw_arrays(Gl::TRIANGLE_STRIP, 0, 4);
        }
        gl.bind_vertex_array(None);
        Ok(())
    }

    /// Uploads the grid of fusion layer `i` to its texture if its key
    /// changed.
    fn upload_fusion_values(&mut self, i: usize, fusion: &FusionLayer) -> Result<(), String> {
        if self.fusion_keys[i].as_deref() == Some(fusion.key.as_str()) {
            return Ok(());
        }
        let gl = &self.gl;
        gl.active_texture(Gl::TEXTURE4);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&self.fusion_textures[i]));
        let values = js_sys::Float32Array::from(&fusion.slice.values[..]);
        gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_array_buffer_view(
            Gl::TEXTURE_2D,
            0,
            Gl::R32F as i32,
            fusion.slice.width as i32,
            fusion.slice.height as i32,
            0,
            Gl::RED,
            Gl::FLOAT,
            Some(&values),
        )
        .map_err(|e| format!("{e:?}"))?;
        nearest_clamped(gl);
        gl.bind_texture(Gl::TEXTURE_2D, None);
        gl.active_texture(Gl::TEXTURE0);
        self.fusion_keys[i] = Some(fusion.key.clone());
        Ok(())
    }

    /// Uploads the colours of a fusion layer.
    fn upload_fusion_lut(&self, fusion: &FusionLayer) -> Result<(), String> {
        let gl = &self.gl;
        gl.active_texture(Gl::TEXTURE5);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&self.fusion_lut_texture));
        gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
            Gl::TEXTURE_2D,
            0,
            Gl::RGBA8 as i32,
            (fusion.lut.len() / 4) as i32,
            1,
            0,
            Gl::RGBA,
            Gl::UNSIGNED_BYTE,
            Some(fusion.lut),
        )
        .map_err(|e| format!("{e:?}"))?;
        nearest_clamped(gl);
        gl.active_texture(Gl::TEXTURE0);
        Ok(())
    }

    /// Uploads an `n×1` RGBA palette (n ≤ 4096) to texture unit 3.
    fn upload_palette(&self, palette: &[u8]) -> Result<(), String> {
        let gl = &self.gl;
        gl.active_texture(Gl::TEXTURE3);
        gl.bind_texture(Gl::TEXTURE_2D, Some(&self.palette_texture));
        gl.tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
            Gl::TEXTURE_2D,
            0,
            Gl::RGBA8 as i32,
            (palette.len() / 4) as i32,
            1,
            0,
            Gl::RGBA,
            Gl::UNSIGNED_BYTE,
            Some(palette),
        )
        .map_err(|e| format!("{e:?}"))?;
        for (parameter, value) in [
            (Gl::TEXTURE_MIN_FILTER, Gl::NEAREST),
            (Gl::TEXTURE_MAG_FILTER, Gl::NEAREST),
            (Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE),
            (Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameteri(Gl::TEXTURE_2D, parameter, value as i32);
        }
        gl.active_texture(Gl::TEXTURE0);
        Ok(())
    }

    /// Sets the uniforms and textures of a label layer.
    fn bind_labels(&self, layer: Option<&LabelLayer>) {
        let (gl, u) = (&self.gl, &self.uniforms);
        if let Some(layer) = layer {
            gl.uniform1f(u.opacity.as_ref(), layer.opacity);
            gl.uniform1i(u.outline.as_ref(), i32::from(layer.outline));
            gl.uniform1i(
                u.has_fractions.as_ref(),
                i32::from(layer.fractions.is_some()),
            );
            gl.uniform1f(u.fraction_lower.as_ref(), layer.fraction_window.0);
            gl.uniform1f(u.fraction_upper.as_ref(), layer.fraction_window.1);
            let heat =
                layer.fractions.is_some() && layer.heat_lut.is_some_and(|l| l.len() == 256 * 4);
            gl.uniform1i(u.heat.as_ref(), i32::from(heat));
            gl.active_texture(Gl::TEXTURE7);
            gl.bind_texture(Gl::TEXTURE_2D, Some(&self.heat_lut_texture));
            gl.active_texture(Gl::TEXTURE6);
            gl.bind_texture(Gl::TEXTURE_2D, Some(&self.fraction_texture));
            gl.active_texture(Gl::TEXTURE1);
            gl.bind_texture(Gl::TEXTURE_2D, Some(&self.label_texture));
            gl.active_texture(Gl::TEXTURE2);
            gl.bind_texture(Gl::TEXTURE_2D, Some(&self.lut_texture));
            gl.active_texture(Gl::TEXTURE0);
        }
    }
}

impl Drop for GlRenderer {
    /// Frees this renderer's GPU objects. The WebGL context belongs to the
    /// canvas, which Leptos may hand to the next viewport when it rebuilds
    /// the view in place: the context is only released (browsers cap live
    /// contexts) once the canvas has left the document.
    fn drop(&mut self) {
        for texture in self.textures.clear() {
            self.gl.delete_texture(Some(&texture));
        }
        self.gl.delete_texture(Some(&self.label_texture));
        self.gl.delete_texture(Some(&self.lut_texture));
        self.gl.delete_texture(Some(&self.fraction_texture));
        self.gl.delete_texture(Some(&self.heat_lut_texture));
        self.gl.delete_texture(Some(&self.palette_texture));
        for texture in &self.fusion_textures {
            self.gl.delete_texture(Some(texture));
        }
        self.gl.delete_texture(Some(&self.fusion_lut_texture));
        self.gl.delete_vertex_array(Some(&self.vao));
        self.gl.delete_program(Some(&self.program));
        release_context(&self.gl, &self.canvas);
    }
}

/// Nearest sampling, clamped at the edges, for the bound 2D texture.
fn nearest_clamped(gl: &Gl) {
    for (parameter, value) in [
        (Gl::TEXTURE_MIN_FILTER, Gl::NEAREST),
        (Gl::TEXTURE_MAG_FILTER, Gl::NEAREST),
        (Gl::TEXTURE_WRAP_S, Gl::CLAMP_TO_EDGE),
        (Gl::TEXTURE_WRAP_T, Gl::CLAMP_TO_EDGE),
    ] {
        gl.tex_parameteri(Gl::TEXTURE_2D, parameter, value as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_key_changes_with_generation_and_slab() {
        let slab = |mode, t| Slab::new(mode, t);
        // A thin image of the identity: the key of today.
        assert_eq!(FrameKey::variant(0, None), 0);
        assert_eq!(
            FrameKey::thin("s", 3),
            FrameKey::with_variant("s", 3, FrameKey::variant(0, None))
        );
        let variants = [
            FrameKey::variant(0, None),
            FrameKey::variant(1, None),
            FrameKey::variant(2, None),
            FrameKey::variant(0, slab(SlabMode::Mip, 20.0)),
            FrameKey::variant(0, slab(SlabMode::MinIp, 20.0)),
            FrameKey::variant(0, slab(SlabMode::Mean, 20.0)),
            FrameKey::variant(0, slab(SlabMode::Mip, 10.0)),
            FrameKey::variant(1, slab(SlabMode::Mip, 20.0)),
        ];
        for (i, a) in variants.iter().enumerate() {
            for b in &variants[i + 1..] {
                assert_ne!(a, b, "{variants:?}");
            }
        }
        // Stable: the same image keeps its texture.
        assert_eq!(
            FrameKey::variant(4, slab(SlabMode::Mean, 7.5)),
            FrameKey::variant(4, slab(SlabMode::Mean, 7.5))
        );
        assert_ne!(
            FrameKey::with_variant("s", 3, variants[3]),
            FrameKey::thin("s", 3)
        );
    }
}
