//! A GLES renderer on Mesa's software rasterizer (a surfaceless EGL device: never a real GPU,
//! no display), shared by the tests that draw with GLES.
#![allow(missing_docs, reason = "test harness")]

use std::sync::Mutex;

use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};
use smithay::backend::renderer::gles::GlesRenderer;

/// The display of the software device, opened once and never closed.
///
/// EGL gives every test of a process the same display. Smithay closes it when its last user
/// goes, and a test that opens it at that moment gets it closed under its feet
/// (`NotInitialized`, `BadDisplay`). A static is never dropped, so there is no last user.
static DISPLAY: Mutex<Option<EGLDisplay>> = Mutex::new(None);

/// A renderer on the software EGL device, or `None` if this machine has none.
#[allow(unsafe_code)]
pub fn software_renderer() -> Result<Option<GlesRenderer>, Box<dyn std::error::Error>> {
    let mut shared = DISPLAY.lock().map_err(|_| "the EGL display is poisoned")?;
    let display = if let Some(display) = shared.as_ref() {
        display.clone()
    } else {
        let Some(device) = EGLDevice::enumerate()?.find(EGLDevice::is_software) else {
            return Ok(None);
        };
        // SAFETY: the device is moved into the display, which keeps it alive; nothing else in
        // the test process creates a display for it.
        shared.insert(unsafe { EGLDisplay::new(device) }?).clone()
    };
    let context = EGLContext::new(&display)?;
    drop(shared);
    // SAFETY: the context was just created, is used by this renderer only, and is current on
    // this thread only.
    Ok(Some(unsafe { GlesRenderer::new(context) }?))
}
