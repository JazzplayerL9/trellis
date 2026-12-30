//! A last pass that multiplies red, green and blue of a finished frame: the night light where
//! the display has no gamma table ([`crate::night_light`] says why that is only the fallback).
//!
//! The frame is composited into a texture of the output's size and drawn from there to the
//! screen through `tint.frag`. Captures never come this way (they are rendered separately),
//! so a screenshot stays neutral.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{
    GlesError, GlesRenderer, GlesTarget, GlesTexProgram, GlesTexture, Uniform, UniformName,
    UniformType,
};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{Bind, Frame as _, Offscreen, Renderer as _, Texture as _};
use smithay::utils::{Buffer as BufferCoord, Physical, Rectangle, Size, Transform};
use tracing::warn;

const SHADER: &str = include_str!("tint.frag");

/// The program, compiled when first needed.
#[derive(Debug, Default)]
enum Program {
    /// Not needed so far.
    #[default]
    NotYet,
    /// The driver refused it.
    Failed,
    /// Ready.
    Ready(GlesTexProgram),
}

/// The pass of one output: its program and the texture frames are drawn to first.
#[derive(Debug, Default)]
pub struct TintPass {
    program: Program,
    buffer: Option<GlesTexture>,
}

fn gles(what: &str, err: &GlesError) -> String {
    format!("tint {what} failed: {err}")
}

impl TintPass {
    /// The program, compiled on first use; `None` if the driver cannot compile it (said once
    /// in the log). Frames are then drawn without the pass.
    fn program(&mut self, renderer: &mut GlesRenderer) -> Option<GlesTexProgram> {
        if matches!(self.program, Program::NotYet) {
            let source = format!(
                "#version 100\n//_DEFINES_\n#if defined(EXTERNAL)\n\
                 #extension GL_OES_EGL_image_external : require\n#endif\n\
                 precision mediump float;\n{SHADER}"
            );
            let uniforms = [UniformName::new("u_factors", UniformType::_3f)];
            self.program = renderer
                .compile_custom_texture_shader(source, &uniforms)
                .map_or_else(
                    |err| {
                        warn!(error = %err, "tint shader unavailable; frames stay neutral");
                        Program::Failed
                    },
                    Program::Ready,
                );
        }
        match &self.program {
            Program::Ready(program) => Some(program.clone()),
            Program::NotYet | Program::Failed => None,
        }
    }

    /// Frees the texture; the next tinted frame makes a new one.
    pub fn rest(&mut self) {
        self.buffer = None;
    }

    /// Draws a frame of `size` into `screen`, each channel multiplied by its factor in
    /// `factors` (`None`: unchanged, without the pass). `draw` composites the frame into the
    /// target it is given.
    ///
    /// # Errors
    /// Returns a description if a buffer cannot be made or bound, or drawing fails.
    pub fn render<T>(
        &mut self,
        renderer: &mut GlesRenderer,
        screen: &mut T,
        size: Size<i32, Physical>,
        factors: Option<[f32; 3]>,
        draw: impl FnOnce(&mut GlesRenderer, &mut GlesTarget<'_>) -> Result<SyncPoint, String>,
    ) -> Result<SyncPoint, String>
    where
        GlesRenderer: for<'a> Bind<T, Framebuffer<'a> = GlesTarget<'a>, Error = GlesError>,
    {
        let pass = factors.and_then(|factors| Some((self.program(renderer)?, factors)));
        let Some((program, factors)) = pass else {
            let mut target =
                Bind::<T>::bind(renderer, screen).map_err(|err| gles("screen bind", &err))?;
            return draw(renderer, &mut target);
        };
        let wanted = Size::from((size.w, size.h));
        if self
            .buffer
            .as_ref()
            .is_some_and(|buffer| buffer.size() != wanted)
        {
            self.buffer = None;
        }
        let texture = match &mut self.buffer {
            Some(texture) => texture,
            empty => empty.insert(
                Offscreen::<GlesTexture>::create_buffer(renderer, Fourcc::Abgr8888, wanted)
                    .map_err(|err| gles("buffer", &err))?,
            ),
        };
        {
            let mut target = Bind::<GlesTexture>::bind(renderer, texture)
                .map_err(|err| gles("buffer bind", &err))?;
            let _ = draw(renderer, &mut target)?;
        }
        let whole: Rectangle<i32, Physical> = Rectangle::from_size(size);
        let source: Rectangle<f64, BufferCoord> =
            Rectangle::from_size(Size::from((f64::from(size.w), f64::from(size.h))));
        let mut target =
            Bind::<T>::bind(renderer, screen).map_err(|err| gles("screen bind", &err))?;
        let mut frame = renderer
            .render(&mut target, size, Transform::Normal)
            .map_err(|err| gles("pass", &err))?;
        frame
            .render_texture_from_to(
                texture,
                source,
                whole,
                &[whole],
                &[whole],
                Transform::Normal,
                1.0,
                Some(&program),
                &[Uniform::new("u_factors", <(f32, f32, f32)>::from(factors))],
            )
            .map_err(|err| gles("pass", &err))?;
        frame.finish().map_err(|err| gles("pass", &err))
    }
}
