//! OpenGL 3.3 Core graphics foundation.
//!
//! This module is the game-side migration boundary for the renderer.  It owns
//! the OpenGL API handle and caches the render state that is expensive or
//! error-prone to repeat on the Bay Trail iGPU.  The existing wgpu renderer
//! remains intact until its draw paths are migrated behind this abstraction.

use glow::HasContext;
use std::sync::Arc;

/// Identifies the graphics backend selected for a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphicsBackendKind {
    OpenGl33,
}

/// Small, backend-neutral frame contract used by renderer migration code.
pub trait GraphicsBackend {
    fn kind(&self) -> GraphicsBackendKind;
    fn resize(&mut self, width: u32, height: u32);
    fn begin_frame(&mut self);
    fn end_frame(&mut self);
}

/// The OpenGL graphics context and its cacheable render state.
pub struct OpenGl33Backend {
    gl: Arc<glow::Context>,
    width: u32,
    height: u32,
    clear_color: [f32; 4],
    depth_enabled: bool,
    blend_enabled: bool,
}

impl OpenGl33Backend {
    pub fn from_gl(gl: glow::Context) -> Self {
        Self {
            gl: Arc::new(gl),
            width: 1,
            height: 1,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            depth_enabled: false,
            blend_enabled: false,
        }
    }

    pub fn glow(&self) -> &Arc<glow::Context> {
        &self.gl
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn set_clear_color(&mut self, red: f32, green: f32, blue: f32, alpha: f32) {
        self.clear_color = [red, green, blue, alpha];
    }

    pub fn set_depth_test(&mut self, enabled: bool) {
        if self.depth_enabled == enabled {
            return;
        }
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            if enabled {
                self.gl.enable(glow::DEPTH_TEST);
            } else {
                self.gl.disable(glow::DEPTH_TEST);
            }
        }
        self.depth_enabled = enabled;
    }

    pub fn set_blend(&mut self, enabled: bool) {
        if self.blend_enabled == enabled {
            return;
        }
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            if enabled {
                self.gl.enable(glow::BLEND);
            } else {
                self.gl.disable(glow::BLEND);
            }
        }
        self.blend_enabled = enabled;
    }

    pub fn clear(&mut self) {
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            self.gl.clear_color(
                self.clear_color[0],
                self.clear_color[1],
                self.clear_color[2],
                self.clear_color[3],
            );
            self.gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
        }
    }

    pub fn check_errors(&self) -> Option<u32> {
        // SAFETY: the glow context is valid for as long as this backend owns it.
        let error = unsafe { self.gl.get_error() };
        (error != glow::NO_ERROR).then_some(error)
    }
}

impl GraphicsBackend for OpenGl33Backend {
    fn kind(&self) -> GraphicsBackendKind {
        GraphicsBackendKind::OpenGl33
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.width = width.max(1);
        self.height = height.max(1);
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            self.gl
                .viewport(0, 0, self.width as i32, self.height as i32);
        }
    }

    fn begin_frame(&mut self) {
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            self.gl.disable(glow::SCISSOR_TEST);
            self.gl.disable(glow::STENCIL_TEST);
        }
    }

    fn end_frame(&mut self) {
        // SAFETY: the glow context is valid for as long as this backend owns it.
        unsafe {
            self.gl.flush();
        }
    }
}
