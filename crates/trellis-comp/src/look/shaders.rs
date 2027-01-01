//! GLES drawing of borders, shadows and rounded surfaces (the GPU twin of [`super::paint`]).
//!
//! Three small fragment shaders, compiled once per renderer. They only run where they are
//! needed: borders and shadows cover thin strips around a window, and a window's own pixels go
//! through Smithay's plain texture program except for the four corner squares, so rounding
//! costs next to nothing on an integrated GPU.
//!
//! If a driver cannot compile them, windows are drawn square with plain borders and no shadow:
//! a working desktop matters more than its corners.

use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
    UniformName, UniformType,
};
use smithay::utils::{Buffer as BufferCoord, Physical, Point, Rectangle, Size, Transform};
use tracing::warn;
use trellis_proto::Rect;
use trellis_proto::config::RgbaColor;

use super::paint::{BorderPaint, ShadowPaint};
use super::shape::{RoundedRect, clip_bounds, corner_split, frame_regions, intersect, px, shrink};

const SHAPE: &str = include_str!("shaders/shape.glsl");
const SURFACE: &str = include_str!("shaders/surface.frag");
const BORDER: &str = include_str!("shaders/border.frag");
const SHADOW: &str = include_str!("shaders/shadow.frag");

/// The compiled programs.
#[derive(Debug, Clone)]
struct Programs {
    surface: GlesTexProgram,
    border: GlesPixelProgram,
    shadow: GlesPixelProgram,
}

/// Whether the programs have been compiled yet.
#[derive(Debug, Default)]
enum Compiled {
    #[default]
    NotYet,
    Failed,
    Ready(Programs),
}

/// Compiled look shaders of one renderer, or the square fallback.
#[derive(Debug, Default)]
pub struct LookShaders {
    programs: Compiled,
}

/// A texture to draw and where.
#[derive(Debug, Clone, Copy)]
pub struct TexturePaint<'a> {
    /// The texture.
    pub texture: &'a GlesTexture,
    /// Part of it to show, in texture pixels.
    pub src: Rectangle<f64, BufferCoord>,
    /// Where that part goes, physical pixels.
    pub dst: Rect,
    /// Shape it is clipped to.
    pub clip: RoundedRect,
    /// Opacity (`0..=1`).
    pub alpha: f32,
    /// The buffer stores its rows bottom first (a `dmabuf` flag).
    pub y_inverted: bool,
}

fn compile(renderer: &mut GlesRenderer) -> Result<Programs, GlesError> {
    let vec4 = |name| UniformName::new(name, UniformType::_4f);
    let float = |name| UniformName::new(name, UniformType::_1f);
    let texture_src = format!(
        "#version 100\n//_DEFINES_\n#if defined(EXTERNAL)\n\
         #extension GL_OES_EGL_image_external : require\n#endif\n{SHAPE}{SURFACE}"
    );
    Ok(Programs {
        surface: renderer.compile_custom_texture_shader(
            texture_src,
            &[
                vec4("u_src"),
                vec4("u_dst"),
                vec4("u_clip"),
                float("u_radius"),
            ],
        )?,
        border: renderer.compile_custom_pixel_shader(
            format!("{SHAPE}{BORDER}"),
            &[
                vec4("u_rect"),
                float("u_radius"),
                float("u_thickness"),
                vec4("u_start"),
                vec4("u_end"),
            ],
        )?,
        shadow: renderer.compile_custom_pixel_shader(
            format!("{SHAPE}{SHADOW}"),
            &[
                UniformName::new("u_origin", UniformType::_2f),
                vec4("u_shape"),
                vec4("u_cast"),
                float("u_radius"),
                float("u_reach"),
                vec4("u_color"),
            ],
        )?,
    })
}

/// A [`Rect`] in Smithay's type.
#[must_use]
pub fn physical(rect: Rect) -> Rectangle<i32, Physical> {
    Rectangle::new(
        Point::from((rect.x, rect.y)),
        Size::from((
            i32::try_from(rect.width).unwrap_or(i32::MAX),
            i32::try_from(rect.height).unwrap_or(i32::MAX),
        )),
    )
}

/// `parts` of `dst` that lie in `places`, relative to `dst`'s corner as Smithay's damage wants
/// them.
#[must_use]
pub fn damage(parts: &[Rect], dst: Rect, places: &[Rect]) -> Vec<Rectangle<i32, Physical>> {
    parts
        .iter()
        .filter_map(|part| intersect(*part, dst))
        .flat_map(|part| {
            places
                .iter()
                .filter_map(move |place| intersect(part, *place))
        })
        .map(|part| {
            physical(Rect {
                x: part.x.saturating_sub(dst.x),
                y: part.y.saturating_sub(dst.y),
                ..part
            })
        })
        .collect()
}

const fn vec4(rect: RoundedRect) -> (f32, f32, f32, f32) {
    (rect.x, rect.y, rect.w, rect.h)
}

fn color(c: RgbaColor) -> (f32, f32, f32, f32) {
    let f = |v: u8| f32::from(v) / 255.0;
    (f(c.r), f(c.g), f(c.b), f(c.a))
}

/// Buffer-space size and full source rectangle for a pixel shader over `rect`, so its
/// `v_coords` run `0..1` and its `size` is in pixels.
fn shader_area(rect: Rect) -> (Rectangle<f64, BufferCoord>, Size<i32, BufferCoord>) {
    let size = physical(rect).size;
    (
        Rectangle::from_size(Size::from((f64::from(size.w), f64::from(size.h)))),
        Size::from((size.w, size.h)),
    )
}

#[allow(clippy::cast_possible_truncation)]
const fn narrow(v: f64) -> f32 {
    v as f32
}

impl LookShaders {
    /// Compiles the programs on first use. Call before starting a frame.
    pub fn prepare(&mut self, renderer: &mut GlesRenderer) {
        if matches!(self.programs, Compiled::NotYet) {
            self.programs = compile(renderer).map_or_else(
                |err| {
                    warn!(error = %err, "look shaders unavailable; drawing square windows");
                    Compiled::Failed
                },
                Compiled::Ready,
            );
        }
    }

    const fn get(&self) -> Option<&Programs> {
        match &self.programs {
            Compiled::Ready(programs) => Some(programs),
            Compiled::NotYet | Compiled::Failed => None,
        }
    }

    /// `true` if the shaders compiled ([`Self::prepare`] ran and succeeded).
    #[must_use]
    pub const fn available(&self) -> bool {
        self.get().is_some()
    }

    /// Draws what lies in `places` of a texture clipped to its shape. Here and below, `places`
    /// must not overlap.
    ///
    /// # Errors
    /// Returns the GLES error if drawing fails.
    pub fn draw_texture(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        paint: &TexturePaint<'_>,
        places: &[Rect],
    ) -> Result<(), GlesError> {
        let bounds = clip_bounds(paint.clip);
        let Some(visible) = intersect(paint.dst, bounds) else {
            return Ok(());
        };
        let programs = self.get();
        let (plain, corners) = if programs.is_some() {
            corner_split(paint.clip, visible)
        } else {
            (vec![visible], Vec::new())
        };
        let dst = physical(paint.dst);
        let mut draw = |parts: &[Rect], program, uniforms: &[Uniform<'_>]| {
            let damage = damage(parts, paint.dst, places);
            if damage.is_empty() {
                return Ok(());
            }
            frame.render_texture_from_to(
                paint.texture,
                paint.src,
                dst,
                &damage,
                &[],
                Transform::Normal,
                paint.alpha,
                program,
                uniforms,
            )
        };
        draw(&plain, None, &[])?;
        let Some(programs) = programs else {
            return Ok(());
        };
        let tex = smithay::backend::renderer::Texture::size(paint.texture);
        let (tw, th) = (f64::from(tex.w.max(1)), f64::from(tex.h.max(1)));
        // Smithay negates the vertical texture coordinate of a bottom-first buffer.
        let sign = if paint.y_inverted { -1.0 } else { 1.0 };
        let src = (
            narrow(paint.src.loc.x / tw),
            narrow(sign * paint.src.loc.y / th),
            narrow(paint.src.size.w / tw),
            narrow(sign * paint.src.size.h / th),
        );
        draw(
            &corners,
            Some(&programs.surface),
            &[
                Uniform::new("u_src", src),
                Uniform::new("u_dst", vec4(RoundedRect::new(paint.dst, 0))),
                Uniform::new("u_clip", vec4(paint.clip)),
                Uniform::new("u_radius", paint.clip.radius),
            ],
        )
    }

    /// Draws a window border.
    ///
    /// # Errors
    /// Returns the GLES error if drawing fails.
    pub fn draw_border(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        border: &BorderPaint,
        places: &[Rect],
    ) -> Result<(), GlesError> {
        let Some(programs) = self.get() else {
            return draw_plain_ring(
                frame,
                border.rect,
                border.thickness,
                border.start,
                border.alpha,
                places,
            );
        };
        let damage = damage(&border.regions(), border.rect, places);
        if damage.is_empty() {
            return Ok(());
        }
        let (src, size) = shader_area(border.rect);
        let shape = RoundedRect::new(border.rect, border.radius);
        frame.render_pixel_shader_to(
            &programs.border,
            src,
            physical(border.rect),
            size,
            Some(&damage),
            border.alpha,
            &[
                Uniform::new("u_rect", vec4(shape)),
                Uniform::new("u_radius", shape.radius),
                Uniform::new("u_thickness", px(border.thickness)),
                Uniform::new("u_start", color(border.start)),
                Uniform::new("u_end", color(border.end)),
            ],
        )
    }

    /// Draws a shadow (nothing without the shaders).
    ///
    /// # Errors
    /// Returns the GLES error if drawing fails.
    pub fn draw_shadow(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        shadow: &ShadowPaint,
        places: &[Rect],
    ) -> Result<(), GlesError> {
        let Some(programs) = self.get() else {
            return Ok(());
        };
        let bounds = shadow.bounds();
        let damage = damage(&shadow.regions(), bounds, places);
        if damage.is_empty() {
            return Ok(());
        }
        let (src, size) = shader_area(bounds);
        let shape = RoundedRect::new(shadow.rect, shadow.radius);
        let origin = RoundedRect::new(bounds, 0);
        frame.render_pixel_shader_to(
            &programs.shadow,
            src,
            physical(bounds),
            size,
            Some(&damage),
            shadow.alpha,
            &[
                Uniform::new("u_origin", (origin.x, origin.y)),
                Uniform::new("u_shape", vec4(shape)),
                Uniform::new(
                    "u_cast",
                    vec4(RoundedRect::new(shadow.cast(), shadow.radius)),
                ),
                Uniform::new("u_radius", shape.radius),
                Uniform::new("u_reach", px(shadow.size)),
                Uniform::new("u_color", color(shadow.color)),
            ],
        )
    }
}

/// Draws a square ring of one color with plain fills: the Privacy Blackout frame, and window
/// borders when the shaders are unavailable. Must not depend on anything that can fail to
/// compile.
///
/// # Errors
/// Returns the GLES error if drawing fails.
pub fn draw_plain_ring(
    frame: &mut GlesFrame<'_, '_>,
    rect: Rect,
    thickness: u32,
    ring: RgbaColor,
    alpha: f32,
    places: &[Rect],
) -> Result<(), GlesError> {
    if thickness == 0 || rect.width == 0 || rect.height == 0 {
        return Ok(());
    }
    let inset = thickness.min(rect.width / 2).min(rect.height / 2).max(1);
    let (r, g, b, a) = color(ring);
    // `draw_solid` blends premultiplied colors.
    let a = a * alpha;
    let fill = Color32F::new(r * a, g * a, b * a, a);
    for part in frame_regions(rect, shrink(rect, inset)) {
        let damage = damage(&[part], part, places);
        if !damage.is_empty() {
            frame.draw_solid(physical(part), &damage, fill)?;
        }
    }
    Ok(())
}
